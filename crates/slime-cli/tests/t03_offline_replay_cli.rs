//! End-to-end CLI verification of T03 disconnected second-host replay via
//! `slime replay <file.slime> --tape <bundle.slmoff> --json` running in a clean
//! empty directory with stripped environment variables (`env_clear()`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_mir::TrapCode;
use slime_replay::task_orders::offline::{
    args_sha256, encode_bundle_bin, CheckpointEntry, Completeness, EffectClass,
    OfflineDecisionBundle, RecordedEffect, ReplayValue, ScheduleRecord, MAX_OFFLINE_BUNDLE_BYTES,
    OFFLINE_BUNDLE_VERSION,
};
use slime_vm::{snapshot_world, Value};

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slime_t03_cli_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock after epoch")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn test_digest(label: &[u8]) -> [u8; 32] {
    args_sha256(&[ReplayValue::Bytes(label.to_vec())])
}

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn run_disconnected(
    cwd: &Path,
    slime_file: &Path,
    bundle_file: &Path,
    extra: &[&str],
) -> (i32, String, String) {
    let out = Command::new(slime_bin())
        .current_dir(cwd)
        .env_clear()
        .arg("replay")
        .arg(slime_file)
        .arg("--tape")
        .arg(bundle_file)
        .args(extra)
        .arg("--json")
        .output()
        .expect("run slime replay");
    let code = out.status.code().unwrap_or(-1);
    (
        code,
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn mk_clock_effect(seq: u64, method: &str, args: Vec<ReplayValue>, outcome: Result<ReplayValue, TrapCode>, deps: Vec<u64>, resource_key: &str) -> RecordedEffect {
    RecordedEffect {
        seq,
        task_id: 0,
        cap: "Clock".into(),
        method: method.into(),
        class: EffectClass::Time,
        args,
        outcome,
        receipt_id: None,
        causal_deps: deps,
        resource_key: Some(resource_key.into()),
        is_write: false,
        checkpoint_ref: None,
    }
}

fn mk_bundle(
    scenario: &str,
    entry_fn: &str,
    effects: Vec<RecordedEffect>,
    checkpoints: Vec<CheckpointEntry>,
    failing_seq: Option<u64>,
    expected_failure: Option<&str>,
    completeness: Completeness,
) -> OfflineDecisionBundle {
    OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: scenario.into(),
        source_host: "host-a".into(),
        program_sha256: test_digest(scenario.as_bytes()),
        initial_world_bytes: None,
        entry_fn: entry_fn.into(),
        entry_args: vec![],
        seed: 17,
        effects,
        schedule: ScheduleRecord::default(),
        checkpoints,
        failing_seq,
        expected_failure: expected_failure.map(str::to_owned),
        completeness,
    }
}

fn write_bundle(path: &Path, bundle: &OfflineDecisionBundle) {
    let encoded = encode_bundle_bin(bundle).expect("encode SLMOFF01 bundle");
    fs::write(path, encoded).expect("write SLMOFF01 bundle");
}

#[test]
fn cli_disconnected_replay_covers_commit_upload_wake_changed_request_and_inconclusive() {
    let host_a = TempDir::new("host_a");
    let host_b = TempDir::new("host_b_empty");

    // 1. Order commit failing step reproduced offline with zero live writes and non-exhaustive disclosure.
    let order_src = host_a.0.join("order_commit.slime");
    fs::write(
        &order_src,
        r#"pub fn run_order() -> u64 uses { Clock } {
    let t = Clock.now_ns()
    let ts_ms = Clock.unix_ms()
    assert t < 1000u64 && ts_ms == 99u64
    ts_ms
}
"#,
    )
    .expect("write order_commit.slime");
    let order_bundle = host_a.0.join("order_commit.slmoff");
    let b1 = mk_bundle(
        "order_commit",
        "run_order",
        vec![
            mk_clock_effect(1, "now_ns", vec![], Ok(ReplayValue::U64(5000)), vec![], "clock"),
            mk_clock_effect(2, "unix_ms", vec![], Ok(ReplayValue::U64(99)), vec![1], "clock"),
        ],
        vec![CheckpointEntry {
            id: 0,
            at_seq: 1,
            world_bytes: None,
            state_digest: test_digest(b"order-cp0"),
            consumed_effects: 1,
            schedule_cursor: 0,
        }],
        Some(2),
        Some("assertion failed"),
        Completeness::NativeInterleavingsUnobserved {
            reason: "single host capture".into(),
        },
    );
    write_bundle(&order_bundle, &b1);
    let (code, stdout, stderr) = run_disconnected(&host_b.0, &order_src, &order_bundle, &[]);
    assert_eq!(code, 1, "expected EXIT_FAIL reproducing failure; stderr={stderr} stdout={stdout}");
    assert!(stdout.contains("\"verdict\":\"reproduced_failure\""), "{stdout}");
    assert!(stdout.contains("\"reproduced_failing_seq\":true"), "{stdout}");
    assert!(stdout.contains("\"live_writes\":0"), "{stdout}");
    assert!(stdout.contains("\"live_reads\":0"), "{stdout}");
    assert!(stdout.contains("\"exhaustive\":false"), "{stdout}");
    assert!(stdout.contains("\"native_interleavings_missing\":true"), "{stdout}");
    assert_eq!(
        fs::read_dir(&host_b.0).expect("read host_b").count(),
        0,
        "disconnected host cwd must stay empty"
    );

    // 2. Re-evaluate pure logic fix against identical external inputs -> exit 0 ("ok").
    let order_fix_src = host_a.0.join("order_commit_fix.slime");
    fs::write(
        &order_fix_src,
        r#"pub fn run_order() -> u64 uses { Clock } {
    let t = Clock.now_ns()
    let ts_ms = Clock.unix_ms()
    if t >= 1000u64 { return 0u64 }
    ts_ms
}
"#,
    )
    .expect("write order_commit_fix.slime");
    let mut b1_ok = b1.clone();
    b1_ok.failing_seq = None;
    b1_ok.expected_failure = None;
    let order_ok_bundle = host_a.0.join("order_ok.slmoff");
    write_bundle(&order_ok_bundle, &b1_ok);
    let (code, stdout, stderr) = run_disconnected(&host_b.0, &order_fix_src, &order_ok_bundle, &[]);
    assert_eq!(code, 0, "stderr={stderr} stdout={stdout}");
    assert!(stdout.contains("\"verdict\":\"ok\""), "{stdout}");
    assert!(stdout.contains("\"live_writes\":0"), "{stdout}");

    // 3. Interrupted upload: prefix followed by Panic trap on deadline wait -> reproduced offline.
    let upload_src = host_a.0.join("upload.slime");
    fs::write(
        &upload_src,
        r#"pub fn run_upload() -> u64 uses { Clock } {
    let t0 = Clock.now_ns()
    let ms = Clock.unix_ms()
    let waited = Clock.sleep_until_ns(500u64)
    t0 + ms + waited
}
"#,
    )
    .expect("write upload.slime");
    let upload_bundle = host_a.0.join("upload.slmoff");
    let b2 = mk_bundle(
        "interrupted_upload",
        "run_upload",
        vec![
            mk_clock_effect(1, "now_ns", vec![], Ok(ReplayValue::U64(100)), vec![], "upload:start"),
            mk_clock_effect(2, "unix_ms", vec![], Ok(ReplayValue::U64(7)), vec![1], "upload:chunk0"),
            mk_clock_effect(
                3,
                "sleep_until_ns",
                vec![ReplayValue::U64(500)],
                Err(TrapCode::Panic),
                vec![2],
                "upload:chunk1",
            ),
        ],
        vec![CheckpointEntry {
            id: 1,
            at_seq: 1,
            world_bytes: None,
            state_digest: test_digest(b"upload-cp1"),
            consumed_effects: 1,
            schedule_cursor: 0,
        }],
        Some(3),
        Some("Panic"),
        Completeness::Complete,
    );
    write_bundle(&upload_bundle, &b2);
    let (code, stdout, stderr) = run_disconnected(&host_b.0, &upload_src, &upload_bundle, &[]);
    assert_eq!(code, 1, "stderr={stderr} stdout={stdout}");
    assert!(stdout.contains("\"scenario\":\"interrupted_upload\""), "{stdout}");
    assert!(stdout.contains("\"reproduced_failing_seq\":true"), "{stdout}");
    assert!(stdout.contains("\"live_writes\":0"), "{stdout}");

    // 4a. Changed request: swapped call order (unix_ms before now_ns) -> exit 2.
    let changed_src = host_a.0.join("changed.slime");
    fs::write(
        &changed_src,
        r#"pub fn run_order() -> u64 uses { Clock } {
    let ts_ms = Clock.unix_ms()
    let t = Clock.now_ns()
    ts_ms + t
}
"#,
    )
    .expect("write changed.slime");
    let (code, stdout, stderr) = run_disconnected(&host_b.0, &changed_src, &order_bundle, &[]);
    assert_eq!(code, 2, "stderr={stderr} stdout={stdout}");
    assert!(stdout.contains("\"verdict\":\"changed_request\""), "{stdout}");
    assert!(stdout.contains("\"kind\":\"changed_request\""), "{stdout}");
    assert!(stdout.contains("\"denied_calls\":1"), "{stdout}");

    // 4b. Changed request argument: sleep_until_ns(501u64) vs recorded 500u64 -> exit 2 + changed_arg_index: 0.
    let changed_arg_src = host_a.0.join("changed_arg.slime");
    fs::write(
        &changed_arg_src,
        r#"pub fn run_upload() -> u64 uses { Clock } {
    let t0 = Clock.now_ns()
    let ms = Clock.unix_ms()
    let waited = Clock.sleep_until_ns(501u64)
    t0 + ms + waited
}
"#,
    )
    .expect("write changed_arg.slime");
    let (code, stdout, stderr) = run_disconnected(&host_b.0, &changed_arg_src, &upload_bundle, &[]);
    assert_eq!(code, 2, "stderr={stderr} stdout={stdout}");
    assert!(stdout.contains("\"verdict\":\"changed_request\""), "{stdout}");
    assert!(stdout.contains("\"changed_arg_index\":0"), "{stdout}");

    // 5. Missed wake bundle replay (disconnected host, no live writes).
    let wake_src = host_a.0.join("missed_wake.slime");
    fs::write(
        &wake_src,
        r#"pub fn run_wake() -> u64 uses { Clock } {
    let t = Clock.now_ns()
    assert t == 0u64
    t
}
"#,
    )
    .expect("write missed_wake.slime");
    let wake_bundle = host_a.0.join("missed_wake.slmoff");
    let b3 = mk_bundle(
        "missed_wake",
        "run_wake",
        vec![mk_clock_effect(1, "now_ns", vec![], Ok(ReplayValue::U64(250)), vec![], "wake")],
        vec![],
        Some(1),
        Some("assertion failed"),
        Completeness::NativeInterleavingsUnobserved {
            reason: "native OS wake ordering unobserved".into(),
        },
    );
    write_bundle(&wake_bundle, &b3);
    let (code, stdout, stderr) = run_disconnected(&host_b.0, &wake_src, &wake_bundle, &[]);
    assert_eq!(code, 1, "stderr={stderr} stdout={stdout}");
    assert!(stdout.contains("\"scenario\":\"missed_wake\""), "{stdout}");
    assert!(stdout.contains("\"reproduced_failing_seq\":true"), "{stdout}");
    assert!(stdout.contains("\"exhaustive\":false"), "{stdout}");

    // 6. Truncated bundle -> exit 4 ("inconclusive").
    let trunc_bundle = host_a.0.join("trunc.slmoff");
    let b4 = mk_bundle(
        "order_commit",
        "run_order",
        vec![
            mk_clock_effect(1, "now_ns", vec![], Ok(ReplayValue::U64(10)), vec![], "clock"),
            mk_clock_effect(2, "unix_ms", vec![], Ok(ReplayValue::U64(20)), vec![1], "clock"),
        ],
        vec![],
        None,
        None,
        Completeness::Truncated {
            reason: "ring buffer wrapped".into(),
        },
    );
    write_bundle(&trunc_bundle, &b4);
    let (code, stdout, stderr) = run_disconnected(&host_b.0, &order_fix_src, &trunc_bundle, &[]);
    assert_eq!(code, 4, "stderr={stderr} stdout={stdout}");
    assert!(stdout.contains("\"verdict\":\"inconclusive\""), "{stdout}");
    assert_eq!(
        fs::read_dir(&host_b.0).expect("read host_b").count(),
        0,
        "disconnected host cwd must remain empty"
    );
}

#[test]
fn cli_checkpoint_resume_with_world_bytes_redacted_tampered_and_oversized_bundle() {
    let host_a = TempDir::new("host_a_cp");
    let host_b = TempDir::new("host_b_cp_empty");

    // 1. `--tick 1` checkpoint resume on a 1-arg entry fn replaces arg[0] with restored world_bytes.
    let cp_src = host_a.0.join("resume.slime");
    fs::write(
        &cp_src,
        r#"pub fn run(start: u32) -> u64 uses { Clock } {
    if start == 0u32 {
        let _ = Clock.now_ns()
    }
    Clock.unix_ms() + start.to_u64()
}
"#,
    )
    .expect("write resume.slime");
    let cp_world = snapshot_world(&Value::U32(1)).expect("snapshot U32(1)").bytes;
    let mut cp_bundle = mk_bundle(
        "checkpoint_resume",
        "run",
        vec![
            mk_clock_effect(1, "now_ns", vec![], Ok(ReplayValue::U64(100)), vec![], "clock"),
            mk_clock_effect(2, "unix_ms", vec![], Ok(ReplayValue::U64(200)), vec![1], "clock"),
        ],
        vec![CheckpointEntry {
            id: 1,
            at_seq: 1,
            world_bytes: Some(cp_world),
            state_digest: test_digest(b"resume-cp1"),
            consumed_effects: 1,
            schedule_cursor: 0,
        }],
        None,
        None,
        Completeness::Complete,
    );
    cp_bundle.entry_args = vec![ReplayValue::U32(0)];
    let cp_path = host_a.0.join("cp.slmoff");
    write_bundle(&cp_path, &cp_bundle);
    let (code, stdout, stderr) =
        run_disconnected(&host_b.0, &cp_src, &cp_path, &["--tick", "1"]);
    assert_eq!(code, 0, "stderr={stderr} stdout={stdout}");
    assert!(stdout.contains("\"verdict\":\"ok\""), "{stdout}");
    assert!(stdout.contains("\"effects_replayed\":1"), "{stdout}");
    assert!(stdout.contains("\"live_writes\":0"), "{stdout}");

    // 2. Redacted bundle exits 4 ("inconclusive").
    let mut redacted_bundle = mk_bundle(
        "redacted",
        "run",
        vec![
            mk_clock_effect(1, "now_ns", vec![], Ok(ReplayValue::U64(100)), vec![], "clock"),
            mk_clock_effect(2, "unix_ms", vec![], Ok(ReplayValue::U64(200)), vec![1], "clock"),
        ],
        vec![],
        None,
        None,
        Completeness::Redacted {
            fields: vec!["auth_token".into()],
        },
    );
    redacted_bundle.entry_args = vec![ReplayValue::U32(0)];
    let red_path = host_a.0.join("redacted.slmoff");
    write_bundle(&red_path, &redacted_bundle);
    let (code, stdout, stderr) = run_disconnected(&host_b.0, &cp_src, &red_path, &[]);
    assert_eq!(code, 4, "stderr={stderr} stdout={stdout}");
    assert!(stdout.contains("\"verdict\":\"inconclusive\""), "{stdout}");
    assert!(stdout.contains("\"exhaustive\":false"), "{stdout}");

    // 3. Tampered SLMOFF01 checksum is rejected with non-zero exit.
    let mut tampered = encode_bundle_bin(&cp_bundle).expect("encode");
    tampered[12] ^= 0x01;
    let tampered_path = host_a.0.join("tampered.slmoff");
    fs::write(&tampered_path, tampered).expect("write tampered");
    let (code, stdout, stderr) = run_disconnected(&host_b.0, &cp_src, &tampered_path, &[]);
    assert_ne!(code, 0, "tampered bundle must fail; stdout={stdout}");
    assert!(
        stderr.contains("checksum mismatch"),
        "expected checksum mismatch stderr, got: {stderr}"
    );

    // 4. Oversized SLMOFF01 file is rejected before reading the full file into memory.
    let big_path = host_a.0.join("oversized.slmoff");
    let big_file = fs::File::create(&big_path).expect("create oversized");
    use std::io::Write as _;
    let mut writer = big_file;
    writer.write_all(b"SLMOFF01").expect("write magic");
    writer
        .set_len((MAX_OFFLINE_BUNDLE_BYTES + 1) as u64)
        .expect("set sparse length");
    let (code, stdout, stderr) = run_disconnected(&host_b.0, &cp_src, &big_path, &[]);
    assert_ne!(code, 0, "oversized bundle must fail; stdout={stdout}");
    assert!(
        stderr.contains("MAX_OFFLINE_BUNDLE_BYTES"),
        "expected size cap error, got: {stderr}"
    );
    assert_eq!(
        fs::read_dir(&host_b.0).expect("read host_b_cp").count(),
        0,
        "disconnected host cwd must remain empty"
    );
}
