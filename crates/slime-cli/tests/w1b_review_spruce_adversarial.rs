//! Blind adversarial review tests for PR #566 (Wave 1B CLI wiring).

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn tmp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "slime-w1b-spruce-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn run_slime(args: &[&str]) -> Output {
    Command::new(slime_bin())
        .args(args)
        .output()
        .expect("spawn slime")
}

#[test]
fn repair_dry_run_preserves_file_and_bad_inputs_fail_closed() {
    let d = tmp_dir("repair");

    // Clean file with --json must succeed with valid cost fields.
    let ok = d.join("ok.slime");
    fs::write(&ok, "pub fn main() -> i32 { 42 }\n").expect("write ok");
    let out_ok = run_slime(&["repair", ok.to_str().expect("utf8 path"), "--json"]);
    assert!(
        out_ok.status.success(),
        "repair ok failed: {}",
        String::from_utf8_lossy(&out_ok.stderr)
    );
    let s_ok = String::from_utf8_lossy(&out_ok.stdout);
    assert!(s_ok.contains("\"total_elapsed_ms\":"), "missing total_elapsed_ms: {s_ok}");
    assert!(s_ok.contains("\"steps\":["), "missing steps: {s_ok}");
    assert!(s_ok.contains("\"initial_errors\":0"), "expected initial_errors:0: {s_ok}");
    assert!(s_ok.contains("\"final_errors\":0"), "expected final_errors:0: {s_ok}");

    // --dry-run must never mutate file on disk.
    let ed04 = d.join("ed04.slime");
    let orig = "pub fn main() -> i32 { let x = 1; x }\n";
    fs::write(&ed04, orig).expect("write ed04");
    let _ = run_slime(&["repair", ed04.to_str().expect("utf8 path"), "--edition", "0.5", "--dry-run"]);
    assert_eq!(fs::read_to_string(&ed04).expect("read ed04"), orig);

    // --max-steps 0 must fail closed.
    let bad_steps = run_slime(&["repair", ok.to_str().expect("utf8 path"), "--max-steps", "0"]);
    assert!(
        !bad_steps.status.success(),
        "expected non-zero exit for --max-steps 0"
    );

    // Missing path must fail closed.
    let missing = d.join("does_not_exist.slime");
    let out_missing = run_slime(&["repair", missing.to_str().expect("utf8 path")]);
    assert!(
        !out_missing.status.success(),
        "expected non-zero exit for missing file"
    );

    // Unfixable type error must fail closed (never exit 0 falsely).
    let broken = d.join("broken.slime");
    fs::write(&broken, "pub fn main() -> i32 { let x: i32 = \"nope\"; x }\n").expect("write broken");
    let out_broken = run_slime(&["repair", broken.to_str().expect("utf8 path"), "--json"]);
    assert!(
        !out_broken.status.success(),
        "expected non-zero exit for unfixable type error: stdout={}",
        String::from_utf8_lossy(&out_broken.stdout)
    );

    // Tampered / non-SLM recording artifact must fail closed.
    let bogus_rec = d.join("bogus.slimerun");
    fs::write(&bogus_rec, b"NOT_A_REAL_SLIME_RECORDING_12345").expect("write bogus rec");
    let out_rec = run_slime(&[
        "repair",
        ok.to_str().expect("utf8 path"),
        "--recording",
        bogus_rec.to_str().expect("utf8 path"),
    ]);
    assert!(
        !out_rec.status.success(),
        "expected non-zero exit for bogus --recording: stdout={} stderr={}",
        String::from_utf8_lossy(&out_rec.stdout),
        String::from_utf8_lossy(&out_rec.stderr)
    );

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn check_gpu_target_and_verify_contracts_fail_closed() {
    let d = tmp_dir("check");

    let ok = d.join("ok.slime");
    fs::write(&ok, "pub fn add(a: i32, b: i32) -> i32 { a + b }\n").expect("write ok");

    // Unknown --gpu-target must fail closed.
    let bad_tgt = run_slime(&["check", ok.to_str().expect("utf8 path"), "--gpu-target", "bogus"]);
    assert!(
        !bad_tgt.status.success(),
        "expected non-zero exit for --gpu-target bogus"
    );

    // Violated contract must fail closed under --verify-contracts.
    let bad_contract = d.join("bad_contract.slime");
    fs::write(
        &bad_contract,
        "pub fn broken(x: i32) -> i32\n  ensures |out| out > x\n{\n  x - 1\n}\n",
    )
    .expect("write bad_contract");
    let out_vc = run_slime(&[
        "check",
        bad_contract.to_str().expect("utf8 path"),
        "--verify-contracts",
    ]);
    assert!(
        !out_vc.status.success(),
        "expected non-zero exit for violated ensures contract: stdout={} stderr={}",
        String::from_utf8_lossy(&out_vc.stdout),
        String::from_utf8_lossy(&out_vc.stderr)
    );

    // Passing contract control.
    let good_contract = d.join("good_contract.slime");
    fs::write(
        &good_contract,
        "pub fn inc(x: i32) -> i32\n  requires x < 1000\n  ensures |out| out == x + 1\n{\n  x + 1\n}\n",
    )
    .expect("write good_contract");
    let out_ok_vc = run_slime(&[
        "check",
        good_contract.to_str().expect("utf8 path"),
        "--verify-contracts",
    ]);
    assert!(
        out_ok_vc.status.success(),
        "valid contract should pass: stdout={} stderr={}",
        String::from_utf8_lossy(&out_ok_vc.stdout),
        String::from_utf8_lossy(&out_ok_vc.stderr)
    );

    // GPU target check on valid pure function.
    let out_portable = run_slime(&[
        "check",
        ok.to_str().expect("utf8 path"),
        "--gpu-target",
        "portable",
    ]);
    assert!(
        out_portable.status.success(),
        "portable gpu-target check on pure fn failed: {}",
        String::from_utf8_lossy(&out_portable.stderr)
    );

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn run_record_gpu_and_no_record_controls() {
    let d = tmp_dir("run");

    let pure = d.join("pure.slime");
    fs::write(&pure, "pub fn main() -> i32 { 7 }\n").expect("write pure");

    // --no-record and --record off must succeed cleanly.
    let r_no = run_slime(&["run", pure.to_str().expect("utf8 path"), "--no-record"]);
    assert!(r_no.status.success(), "run --no-record failed: {}", String::from_utf8_lossy(&r_no.stderr));
    let r_off = run_slime(&["run", pure.to_str().expect("utf8 path"), "--record", "off"]);
    assert!(r_off.status.success(), "run --record off failed: {}", String::from_utf8_lossy(&r_off.stderr));

    // --record-gpu on a non-GPU module must fail closed without creating a fake SLMDEVR1.
    let fake_env = d.join("non_gpu.slmdevr1");
    let r_bad_gpu = run_slime(&[
        "run",
        pure.to_str().expect("utf8 path"),
        "--record-gpu",
        fake_env.to_str().expect("utf8 path"),
    ]);
    assert!(
        !r_bad_gpu.status.success(),
        "expected non-zero exit for --record-gpu on non-GPU module"
    );
    assert!(
        !fake_env.exists(),
        "--record-gpu must not create output file on failure"
    );

    // --record-gpu on a real @cpu_gpu module must emit SLMDEVR1 with honest software marker.
    let gpu = d.join("gpu_demo.slime");
    fs::write(
        &gpu,
        "@cpu_gpu\npub fn double_it(x: f32) -> f32 { x + x }\npub fn main() -> i32 { 0 }\n",
    )
    .expect("write gpu");
    let gpu_env = d.join("gpu.slmdevr1");
    let r_gpu = run_slime(&[
        "run",
        gpu.to_str().expect("utf8 path"),
        "--record-gpu",
        gpu_env.to_str().expect("utf8 path"),
    ]);
    assert!(
        r_gpu.status.success(),
        "--record-gpu on @cpu_gpu failed: stdout={} stderr={}",
        String::from_utf8_lossy(&r_gpu.stdout),
        String::from_utf8_lossy(&r_gpu.stderr)
    );
    let raw = fs::read_to_string(&gpu_env).expect("read gpu.slmdevr1");
    assert!(raw.contains("SLMDEVR1"), "missing SLMDEVR1 magic: {raw}");
    assert!(
        !raw.contains("\"is_real_gpu\":true") && !raw.contains("\"is_real_gpu\": true"),
        "software CpuOracle envelope must not claim is_real_gpu=true: {raw}"
    );

    let _ = fs::remove_dir_all(&d);
}
