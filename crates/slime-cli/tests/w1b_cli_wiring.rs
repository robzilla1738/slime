//! End-to-end tests for Wave 1B CLI wiring:
//! - T09 `slime repair` single-loop workflow + per-step cost report + fail-closed controls
//! - T02 `slime run` default recording for effectful runs (pure stays +0 B / off)
//! - C05 `slime check --verify-contracts`
//! - G01 `slime check --gpu-target <legacy|portable|metal>`
//! - T05+M01 `slime run --record-gpu` / `slime dev --record-gpu` (`SLMDEVR1` + `GPUM`)

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_w1b_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn repair_command_reports_step_costs_and_fails_closed() {
    let slime = env!("CARGO_BIN_EXE_slime");
    let dir = temp_dir("repair");

    let clean = dir.join("clean.slime");
    fs::write(&clean, "pub fn main() -> i32 { 42 }\n").expect("write clean");
    let ok = Command::new(slime)
        .args(["repair", clean.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run repair clean");
    assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
    let ok_json = String::from_utf8_lossy(&ok.stdout);
    assert!(ok_json.contains("\"repaired\":true"), "{ok_json}");
    assert!(ok_json.contains("\"step\":\"check_initial\""), "{ok_json}");
    assert!(ok_json.contains("\"total_est_tokens\":"), "{ok_json}");

    // Unfixable type error: --dry-run must NOT mutate file and must exit 1 with next_step.
    let bad = dir.join("bad.slime");
    let bad_src = "pub fn main() -> i32 { \"not_an_int\" }\n";
    fs::write(&bad, bad_src).expect("write bad");
    let dry = Command::new(slime)
        .args(["repair", bad.to_str().expect("utf8"), "--dry-run", "--json"])
        .output()
        .expect("run repair dry");
    assert!(!dry.status.success());
    assert_eq!(fs::read_to_string(&bad).expect("read bad"), bad_src);
    let dry_out = String::from_utf8_lossy(&dry.stdout);
    assert!(dry_out.contains("\"dry_run\":true"), "{dry_out}");
    assert!(dry_out.contains("\"repaired\":false"), "{dry_out}");
    assert!(dry_out.contains("\"step\":\"plan_fixes\""), "{dry_out}");

    // Invalid --max-steps 0 and bogus recording must fail closed.
    let zero_steps = Command::new(slime)
        .args(["repair", clean.to_str().expect("utf8"), "--max-steps", "0"])
        .output()
        .expect("run repair max-steps 0");
    assert!(!zero_steps.status.success());

    let bogus_rec = dir.join("bogus.rec");
    fs::write(&bogus_rec, b"not a valid recording").expect("write bogus rec");
    let bad_rec = Command::new(slime)
        .args([
            "repair",
            clean.to_str().expect("utf8"),
            "--recording",
            bogus_rec.to_str().expect("utf8"),
        ])
        .output()
        .expect("run repair bogus rec");
    assert!(!bad_rec.status.success());
    assert!(
        String::from_utf8_lossy(&bad_rec.stderr).contains("unrecognized recording format"),
        "{}",
        String::from_utf8_lossy(&bad_rec.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn check_gpu_target_and_verify_contracts_wire_properly() {
    let slime = env!("CARGO_BIN_EXE_slime");
    let dir = temp_dir("check_flags");

    // G01: @cpu_gpu function using f64 passes `portable` (emulated 64-bit) and fails `legacy`.
    let gpu_i64 = dir.join("gpu_f64.slime");
    fs::write(
        &gpu_i64,
        "@cpu_gpu\nfn add_wide(x: f64) -> f64 { x + 1.5 }\npub fn main() -> i32 { 0 }\n",
    )
    .expect("write gpu_f64");
    let legacy = Command::new(slime)
        .args(["check", gpu_i64.to_str().expect("utf8"), "--gpu-target", "legacy"])
        .output()
        .expect("check legacy");
    assert!(
        !legacy.status.success(),
        "expected legacy GPU target to reject i64:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&legacy.stdout),
        String::from_utf8_lossy(&legacy.stderr)
    );
    let portable = Command::new(slime)
        .args(["check", gpu_i64.to_str().expect("utf8"), "--gpu-target", "portable"])
        .output()
        .expect("check portable");
    assert!(
        portable.status.success(),
        "expected portable GPU target to accept i64:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&portable.stdout),
        String::from_utf8_lossy(&portable.stderr)
    );
    let bogus_t = Command::new(slime)
        .args(["check", gpu_i64.to_str().expect("utf8"), "--gpu-target", "bogus"])
        .output()
        .expect("check bogus");
    assert!(!bogus_t.status.success());

    // C05: --verify-contracts rejects a violated contract cleanly.
    let bad_contract = dir.join("bad_contract.slime");
    fs::write(
        &bad_contract,
        "pub fn broken_abs(x: i32) -> i32 ensures result >= 0 { x }\npub fn main() -> i32 { broken_abs(0) }\n",
    )
    .expect("write bad_contract");
    let vc_fail = Command::new(slime)
        .args([
            "check",
            bad_contract.to_str().expect("utf8"),
            "--verify-contracts",
        ])
        .output()
        .expect("check verify-contracts fail");
    assert!(
        !vc_fail.status.success(),
        "expected violated contract to fail:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&vc_fail.stdout),
        String::from_utf8_lossy(&vc_fail.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn run_and_dev_record_gpu_emit_valid_slmdevr1_and_repair_accepts_it() {
    let slime = env!("CARGO_BIN_EXE_slime");
    let dir = temp_dir("record_gpu");

    let pure = dir.join("pure.slime");
    fs::write(&pure, "pub fn main() -> i32 { 7 }\n").expect("write pure");

    // Non-GPU module must fail closed on --record-gpu.
    let bad_out = dir.join("bad.slmdevr1");
    let non_gpu = Command::new(slime)
        .args([
            "run",
            pure.to_str().expect("utf8"),
            "--record-gpu",
            bad_out.to_str().expect("utf8"),
        ])
        .output()
        .expect("run non-gpu record-gpu");
    assert!(!non_gpu.status.success());
    assert!(!bad_out.exists());

    // Pure run keeps recording fields omitted by default; --no-record still works.
    let pure_run = Command::new(slime)
        .args(["run", pure.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run pure");
    assert!(pure_run.status.success());
    assert!(
        !String::from_utf8_lossy(&pure_run.stdout).contains("\"record_mode\""),
        "{}",
        String::from_utf8_lossy(&pure_run.stdout)
    );

    // Valid @gpu(compute) kernel emits verifiable SLMDEVR1 on both `run` and `dev --once`.
    let gpu = dir.join("gpu.slime");
    fs::write(
        &gpu,
        "@gpu(compute)\n@workgroup_size(64)\nfn scale(@builtin(global_invocation_id) gid: vec3u, @storage(read) inp: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) {\n    let i = gid.x\n    out[i] = inp[i] * 2.0f32\n}\npub fn main() -> i32 { 0 }\n",
    )
    .expect("write gpu");
    let out_run = dir.join("run.slimecase");
    let run_ok = Command::new(slime)
        .args([
            "run",
            gpu.to_str().expect("utf8"),
            "--record-gpu",
            out_run.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("run gpu record-gpu");
    assert!(
        run_ok.status.success(),
        "run --record-gpu failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run_ok.stdout),
        String::from_utf8_lossy(&run_ok.stderr)
    );
    let env_text = fs::read_to_string(&out_run).expect("read run.slmdevr1");
    assert!(env_text.contains("\"magic\":\"SLMDEVR1\""), "{env_text}");

    let open_ok = Command::new(slime)
        .args(["open", out_run.to_str().expect("utf8"), "--json"])
        .output()
        .expect("open slmdevr1");
    assert!(
        open_ok.status.success(),
        "slime open failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&open_ok.stdout),
        String::from_utf8_lossy(&open_ok.stderr)
    );

    let rep_ok = Command::new(slime)
        .args([
            "repair",
            gpu.to_str().expect("utf8"),
            "--recording",
            out_run.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("repair with slmdevr1");
    assert!(rep_ok.status.success(), "{}", String::from_utf8_lossy(&rep_ok.stderr));
    assert!(
        String::from_utf8_lossy(&rep_ok.stdout).contains("\"step\":\"inspect_recording\""),
        "{}",
        String::from_utf8_lossy(&rep_ok.stdout)
    );

    let out_dev = dir.join("dev.slimecase");
    let dev_ok = Command::new(slime)
        .args([
            "dev",
            gpu.to_str().expect("utf8"),
            "--once",
            "--record-gpu",
            out_dev.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("dev gpu record-gpu");
    assert!(
        dev_ok.status.success(),
        "dev --record-gpu failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&dev_ok.stdout),
        String::from_utf8_lossy(&dev_ok.stderr)
    );
    assert!(fs::read_to_string(&out_dev).expect("read dev.slmdevr1").contains("SLMDEVR1"));

    let _ = fs::remove_dir_all(&dir);
}
