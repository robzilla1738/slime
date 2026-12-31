//! Integration checks proving `slime open` inspects `SLMDEVR1` device replay
//! envelopes offline, rejects tampered digests, and reports CPU-only honesty flags.

use std::fs;
use std::process::Command;

use slime_gpu::capabilities::{
    GpuBackendKind, GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuFeatureFlags,
};
use slime_gpu::device_replay::{
    CaptureOverhead, DeviceReplayRecord, DiagnosticCheckpoint, DispatchShape, ExecutionPlan,
    FenceOutcome, FenceOutcomeRecord, LaneElemKind, PlanStage, PlannedBuffer, RecordedInput,
    ReplayBackend, ReplayPrecision,
};
use slime_gpu::hash::sha256_hex;

fn build_record(kind: GpuBackendKind, class: GpuDeviceClass, gpu_ns: Option<u64>) -> DeviceReplayRecord {
    let info = GpuDeviceInfo {
        backend: kind,
        device_name: "Test Adapter".into(),
        vendor: "Test".into(),
        vendor_id: 1,
        device_id: 2,
        architecture: "arch".into(),
        driver_version: "1.0".into(),
        device_class: class,
        limits: GpuDeviceLimits::default(),
        features: GpuFeatureFlags::NONE,
    };
    let bytes: Vec<u8> = (0u32..19).flat_map(|i| (i as f32).to_le_bytes()).collect();
    let shader_sha = sha256_hex(b"stage0");
    DeviceReplayRecord {
        graph_name: "cli_t05_odd".into(),
        graph_sha256: sha256_hex(b"cli_t05_odd"),
        build_id: "test-build".into(),
        backend: ReplayBackend::from_device_info(&info),
        precision: ReplayPrecision::exact_portable(shader_sha.clone()),
        shape: DispatchShape::direct([8, 1, 1], [19, 1, 1]).expect("shape"),
        plan: ExecutionPlan {
            stages: vec![PlanStage {
                index: 0,
                name: "s0".into(),
                entry_name: "s0".into(),
                shader_sha256: shader_sha,
                workgroup_size: [8, 1, 1],
                buffer_bindings: vec!["out".into()],
            }],
            resident_buffers: vec![PlannedBuffer {
                label: "out".into(),
                byte_size: 76,
                resident_only: true,
            }],
            normal_readback_bytes: 0,
            normal_sync_points: 0,
        },
        inputs: vec![RecordedInput::inline("in0", &bytes).expect("inline")],
        fence_outcomes: vec![FenceOutcomeRecord {
            submission_id: 1,
            queue_id: 0,
            epoch: 1,
            fence_value: 1,
            outcome: FenceOutcome::Completed,
            gpu_ns,
            sync_barrier_inserted: true,
            detail: "s0".into(),
        }],
        checkpoints: vec![DiagnosticCheckpoint::completed_with_bytes(
            0,
            "s0_out",
            "out",
            0,
            LaneElemKind::F32,
            &bytes,
            true,
            1,
        )
        .expect("checkpoint")],
        capture_overhead: CaptureOverhead {
            capture_enabled: true,
            normal_readback_bytes: 0,
            normal_sync_points: 0,
            capture_readback_bytes: 76,
            capture_staging_bytes: 76,
            capture_sync_barriers: 1,
            extra_readback_bytes: 76,
            extra_staging_bytes: 76,
            extra_sync_barriers: 1,
            restored_readback_bytes: Some(0),
            restored_sync_points: Some(0),
            no_readback_restored: true,
        },
    }
}

#[test]
fn slime_open_inspects_device_replay_and_rejects_tamper() {
    let dir = std::env::temp_dir().join(format!("slime_t05_cli_{}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    let cpu_path = dir.join("cpu_replay.slimecase");
    let hw_path = dir.join("hw_replay.slimecase");
    let bad_path = dir.join("bad_replay.slimecase");

    let cpu_json = build_record(GpuBackendKind::CpuOracle, GpuDeviceClass::SoftwareCpu, None)
        .encode_json()
        .expect("encode cpu");
    let hw_json = build_record(GpuBackendKind::Metal, GpuDeviceClass::IntegratedGpu, Some(950))
        .encode_json()
        .expect("encode hw");
    let bad_json = hw_json.replace("cli_t05_odd", "tampered_name");

    fs::write(&cpu_path, &cpu_json).expect("write cpu");
    fs::write(&hw_path, &hw_json).expect("write hw");
    fs::write(&bad_path, &bad_json).expect("write bad");

    let slime = env!("CARGO_BIN_EXE_slime");

    let out_cpu = Command::new(slime)
        .args(["open", cpu_path.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run slime open cpu");
    assert!(out_cpu.status.success(), "stderr: {}", String::from_utf8_lossy(&out_cpu.stderr));
    let cpu_stdout = String::from_utf8_lossy(&out_cpu.stdout);
    assert!(cpu_stdout.contains("\"format\":\"SLMDEVR1\""), "{cpu_stdout}");
    assert!(cpu_stdout.contains("\"is_real_gpu\":false"), "{cpu_stdout}");
    assert!(cpu_stdout.contains("\"can_certify_device_timing\":false"), "{cpu_stdout}");
    assert!(cpu_stdout.contains("\"can_certify_driver_fault\":false"), "{cpu_stdout}");
    assert!(cpu_stdout.contains("\"odd_tile_tail\":3"), "{cpu_stdout}");
    assert!(cpu_stdout.contains("\"no_readback_restored\":true"), "{cpu_stdout}");

    let out_hw = Command::new(slime)
        .args(["open", hw_path.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run slime open hw");
    assert!(out_hw.status.success(), "stderr: {}", String::from_utf8_lossy(&out_hw.stderr));
    let hw_stdout = String::from_utf8_lossy(&out_hw.stdout);
    assert!(hw_stdout.contains("\"is_real_gpu\":true"), "{hw_stdout}");
    assert!(hw_stdout.contains("\"can_certify_device_timing\":true"), "{hw_stdout}");
    assert!(hw_stdout.contains("\"can_certify_driver_fault\":true"), "{hw_stdout}");

    let out_bad = Command::new(slime)
        .args(["open", bad_path.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run slime open bad");
    assert!(!out_bad.status.success(), "tampered SLMDEVR1 must be rejected");

    let unrelated_path = dir.join("unrelated.json");
    fs::write(&unrelated_path, "{\"note\":\"mentions SLMDEVR1\"}").expect("write unrelated");
    let out_unrelated = Command::new(slime)
        .args(["open", unrelated_path.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run slime open unrelated");
    assert!(!out_unrelated.status.success());
    assert!(!String::from_utf8_lossy(&out_unrelated.stderr).contains("expected magic"));

    let _ = fs::remove_dir_all(&dir);
}
