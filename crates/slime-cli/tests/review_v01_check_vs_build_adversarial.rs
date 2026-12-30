//! Independent blind adversarial CLI tests for V01 check-time backend verification
//! and the zero pass-check-then-fail-to-build invariant across VM, JIT, Native, and Wasm32.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn slime(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(repo_root())
        .args(args)
        .output()
        .expect("run slime")
}

fn run_wasm(wasm_path: &PathBuf) -> Output {
    Command::new("node")
        .current_dir(repo_root())
        .arg("conformance/wasm_runner.mjs")
        .arg(wasm_path)
        .arg("main")
        .output()
        .expect("run wasm_runner.mjs")
}

fn out_text(o: &Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn h04_v01_cases_never_pass_check_then_fail_build() {
    let dir = temp_dir("v01_h04_cases");

    // 1. feature.verify_std_verify on wasm: builds & runs cleanly after passing check.
    let verify_src = "conformance/cases/feature/verify_std_verify.slime";
    let chk = slime(&["check", verify_src, "--target", "web", "--release"]);
    assert!(chk.status.success(), "verify_std_verify check failed:\n{}", out_text(&chk));
    let verify_out = dir.join("verify_std_verify");
    let bld = slime(&[
        "build",
        verify_src,
        "--target",
        "web",
        "--release",
        "-o",
        verify_out.to_str().expect("utf8 path"),
    ]);
    assert!(bld.status.success(), "verify_std_verify wasm build failed:\n{}", out_text(&bld));
    let wasm = dir.join("verify_std_verify/verify_std_verify.wasm");
    let wrun = run_wasm(&wasm);
    assert!(wrun.status.success(), "verify_std_verify wasm run failed:\n{}", out_text(&wrun));

    // 2. feature.tooling_extern_c on jit (unused extern "c").
    let ext_src = "conformance/cases/feature/tooling_extern_c.slime";
    let chk = slime(&["check", ext_src, "--target", "jit"]);
    assert!(chk.status.success(), "tooling_extern_c check failed:\n{}", out_text(&chk));
    let jrun = slime(&["run", ext_src, "--backend", "jit", "--no-record", "--io-mode", "memory"]);
    assert!(jrun.status.success(), "tooling_extern_c jit run failed:\n{}", out_text(&jrun));

    // 3. library.op.408 / 409 on vm (must pass post-S02) and wasm (must fail at check time with E0426).
    for src in [
        "conformance/cases/op/408_chan_recv_wait.slime",
        "conformance/cases/op/409_chan_send_wait.slime",
    ] {
        let vm_chk = slime(&["check", src, "--target", "vm"]);
        assert!(vm_chk.status.success(), "{src} vm check failed:\n{}", out_text(&vm_chk));
        let vm_run = slime(&["run", src, "--backend", "vm", "--no-record", "--io-mode", "memory"]);
        assert!(vm_run.status.success(), "{src} vm run failed:\n{}", out_text(&vm_run));

        let w_chk = slime(&["check", src, "--target", "web", "--release"]);
        assert!(!w_chk.status.success(), "{src} unexpectedly passed web release check");
        assert!(
            out_text(&w_chk).contains("E0426"),
            "{src} web release check missing E0426:\n{}",
            out_text(&w_chk)
        );
    }

    // 4. library.builtin.builtin.dbg.free on wasm release fails at check with E_RELEASE_DEV_CAP,
    //    while dev check passes.
    let dbg_src = "conformance/cases/library/builtin__builtin.dbg.free.slime";
    let dbg_rel = slime(&["check", dbg_src, "--target", "web", "--release"]);
    assert!(!dbg_rel.status.success(), "dbg release web check must fail");
    assert!(
        out_text(&dbg_rel).contains("E_RELEASE_DEV_CAP"),
        "dbg release web check missing E_RELEASE_DEV_CAP:\n{}",
        out_text(&dbg_rel)
    );
    let dbg_dev = slime(&["check", dbg_src, "--target", "web"]);
    assert!(dbg_dev.status.success(), "dbg dev web check should pass:\n{}", out_text(&dbg_dev));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blind_transitive_dbg_helper_rejected_at_release_check() {
    let dir = temp_dir("v01_dbg_helper");
    let src = dir.join("dbg_helper.slime");
    fs::write(
        &src,
        "fn helper(x: i32) -> i32 { dbg(x) }\npub fn main() { assert helper(7i32) == 7i32 }\n",
    )
    .expect("write src");
    let s = src.to_str().expect("utf8 path");
    for target in ["web", "native"] {
        let chk = slime(&["check", s, "--target", target, "--release"]);
        assert!(!chk.status.success(), "helper dbg({target} --release) must fail check");
        assert!(
            out_text(&chk).contains("E_RELEASE_DEV_CAP"),
            "helper dbg({target} --release) missing E_RELEASE_DEV_CAP:\n{}",
            out_text(&chk)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blind_par_for_u64_wasm_check_matches_build() {
    let dir = temp_dir("v01_par_for_u64");
    let src = dir.join("par_for_u64.slime");
    fs::write(
        &src,
        "pub fn main() {\n    let total: u64 = par for i in 1u64..5u64 { i }\n    assert total == 10u64\n}\n",
    )
    .expect("write src");
    let s = src.to_str().expect("utf8 path");
    let chk = slime(&["check", s, "--target", "web", "--release"]);
    if chk.status.success() {
        let out_base = dir.join("par_for_u64");
        let bld = slime(&[
            "build",
            s,
            "--target",
            "web",
            "--release",
            "-o",
            out_base.to_str().expect("utf8 path"),
        ]);
        assert!(
            bld.status.success(),
            "par for u64 PASSED slime check --target web --release but FAILED build:\n{}",
            out_text(&bld)
        );
        let wrun = run_wasm(&dir.join("par_for_u64/par_for_u64.wasm"));
        assert!(wrun.status.success(), "par for u64 wasm run failed:\n{}", out_text(&wrun));
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blind_called_extern_c_without_library_check_matches_jit_build() {
    let dir = temp_dir("v01_called_extern_jit");
    let src = dir.join("called_extern.slime");
    fs::write(
        &src,
        "@!trusted\nextern \"c\" fn slime_missing_sym(x: i32) -> i32;\npub fn main() {\n    let _ = slime_missing_sym(1i32)\n}\n",
    )
    .expect("write src");
    let s = src.to_str().expect("utf8 path");
    let chk = slime(&["check", s, "--target", "jit"]);
    let jrun = slime(&["run", s, "--backend", "jit", "--no-record", "--io-mode", "memory"]);
    if chk.status.success() {
        assert!(
            jrun.status.success(),
            "called extern \"c\" PASSED `slime check --target jit` but FAILED `slime run --backend jit`:\n{}",
            out_text(&jrun)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blind_dead_helper_calling_extern_c_without_library_in_jit() {
    let dir = temp_dir("v01_dead_extern_jit");
    let src = dir.join("dead_extern.slime");
    fs::write(
        &src,
        "@!trusted\nextern \"c\" fn slime_missing_sym(x: i32) -> i32;\nfn dead() -> i32 { slime_missing_sym(1i32) }\npub fn main() {\n    assert 1i32 == 1i32\n}\n",
    )
    .expect("write src");
    let s = src.to_str().expect("utf8 path");
    let chk = slime(&["check", s, "--target", "jit"]);
    if chk.status.success() {
        let jrun = slime(&["run", s, "--backend", "jit", "--no-record", "--io-mode", "memory"]);
        assert!(
            jrun.status.success(),
            "dead helper calling extern \"c\" PASSED `slime check --target jit` but FAILED `slime run --backend jit`:\n{}",
            out_text(&jrun)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blind_user_pub_fn_non_abi_wasm_check_matches_build() {
    let dir = temp_dir("v01_pub_vec_wasm");
    let src = dir.join("pub_vec.slime");
    fs::write(
        &src,
        "pub fn consume(v: Vec<i32>) -> i32 { v.len().to_i32() }\npub fn main() {\n    let mut v: Vec<i32> = Vec.new()\n    v.push(42i32)\n    assert consume(v) == 1i32\n}\n",
    )
    .expect("write src");
    let s = src.to_str().expect("utf8 path");
    let chk = slime(&["check", s, "--target", "web", "--release"]);
    if chk.status.success() {
        let out_base = dir.join("pub_vec");
        let bld = slime(&[
            "build",
            s,
            "--target",
            "web",
            "--release",
            "-o",
            out_base.to_str().expect("utf8 path"),
        ]);
        assert!(
            bld.status.success(),
            "pub fn Vec<i32> PASSED `slime check --target web --release` but FAILED build:\n{}",
            out_text(&bld)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}
