//! Independent blind adversarial CLI tests for T03 (`slime replay --tape <bundle.slmoff>`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_replay::task_orders::offline::{
    args_sha256, encode_bundle_bin, CheckpointEntry, Completeness, EffectClass,
    OfflineDecisionBundle, RecordedEffect, ReplayValue, ScheduleRecord, OFFLINE_BUNDLE_VERSION,
};
use slime_vm::{snapshot_world, Value};

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slime_t03_rev_cli_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_replay(cwd: &Path, src: &Path, bundle: &Path, extra: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(cwd)
        .env_clear()
        .arg("replay")
        .arg(src)
        .arg("--tape")
        .arg(bundle)
        .args(extra)
        .arg("--json")
        .output()
        .expect("exec slime");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn cli_rejects_tampered_redacted_and_handles_checkpoint_resume_without_writes() {
    let host_a = TempDir::new("host_a");
    let host_b = TempDir::new("host_b");

    let src = host_a.0.join("prog.slime");
    fs::write(
        &src,
        r#"pub fn run(start: u32) -> u64 uses { Clock } {
    if start == 0u32 {
        let _a = Clock.now_ns()
    }
    Clock.unix_ms()
}
"#,
    )
    .expect("write prog");

    let mk_bundle = |completeness: Completeness, cp_world: Option<Vec<u8>>| OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "adv_cli".into(),
        source_host: "host-a".into(),
        program_sha256: args_sha256(&[ReplayValue::Bytes(b"adv_cli".to_vec())]),
        initial_world_bytes: None,
        entry_fn: "run".into(),
        entry_args: vec![ReplayValue::U32(0)],
        seed: 0,
        effects: vec![
            RecordedEffect {
                seq: 1,
                task_id: 0,
                cap: "Clock".into(),
                method: "now_ns".into(),
                class: EffectClass::Time,
                args: vec![],
                outcome: Ok(ReplayValue::U64(111)),
                receipt_id: None,
                causal_deps: vec![],
                resource_key: Some("clk".into()),
                is_write: false,
                checkpoint_ref: None,
            },
            RecordedEffect {
                seq: 2,
                task_id: 0,
                cap: "Clock".into(),
                method: "unix_ms".into(),
                class: EffectClass::Time,
                args: vec![],
                outcome: Ok(ReplayValue::U64(222)),
                receipt_id: None,
                causal_deps: vec![1],
                resource_key: Some("clk".into()),
                is_write: false,
                checkpoint_ref: None,
            },
        ],
        schedule: ScheduleRecord::default(),
        checkpoints: vec![CheckpointEntry {
            id: 1,
            at_seq: 1,
            world_bytes: cp_world,
            state_digest: args_sha256(&[ReplayValue::Bytes(b"cp1".to_vec())]),
            consumed_effects: 1,
            schedule_cursor: 0,
        }],
        failing_seq: None,
        expected_failure: None,
        completeness,
    };

    // 1. Tampered byte in valid SLMOFF01 bundle must fail cleanly (non-zero, no panic).
    let good = mk_bundle(Completeness::Complete, None);
    let mut bytes = encode_bundle_bin(&good).expect("encode");
    bytes[16] ^= 0x42;
    let bad_path = host_a.0.join("tampered.slmoff");
    fs::write(&bad_path, &bytes).expect("write tampered");
    let (code, _out, err) = run_replay(&host_b.0, &src, &bad_path, &[]);
    assert_ne!(code, 0, "tampered SLMOFF01 must fail");
    assert!(!err.contains("panicked"), "must not panic: {err}");

    // 2. Redacted bundle must return exit 4 (inconclusive).
    let red = mk_bundle(
        Completeness::Redacted {
            fields: vec!["token".into()],
        },
        None,
    );
    let red_path = host_a.0.join("redacted.slmoff");
    fs::write(&red_path, encode_bundle_bin(&red).expect("encode")).expect("write redacted");
    let (code, out, err) = run_replay(&host_b.0, &src, &red_path, &[]);
    assert_eq!(code, 4, "redacted must be inconclusive; stdout={out} stderr={err}");
    assert!(out.contains("\"verdict\":\"inconclusive\""), "{out}");

    // 3. Checkpoint resume with `cp.world_bytes` replacing/matching single `start: u32` param.
    //    `run(start: u32)` has arity 1; passing --tick 1 must NOT crash with arity mismatch!
    let cp_snap = snapshot_world(&Value::U32(1)).expect("snap").bytes;
    let cp_bundle = mk_bundle(Completeness::Complete, Some(cp_snap));
    let cp_path = host_a.0.join("cp.slmoff");
    fs::write(&cp_path, encode_bundle_bin(&cp_bundle).expect("encode")).expect("write cp");
    let (code, out, err) = run_replay(&host_b.0, &src, &cp_path, &["--tick", "1"]);
    assert_eq!(
        code, 0,
        "checkpoint resume with world_bytes failed (arity mismatch?): stdout={out} stderr={err}"
    );
    assert!(out.contains("\"verdict\":\"ok\""), "{out}");
    assert_eq!(fs::read_dir(&host_b.0).expect("readdir").count(), 0);
}
