//! End-to-end T05 verification:
//! - Canonical `SLMDEVR1` recording & strict fail-closed decoding (graph, backend,
//!   precision, shape, plan, inline/regenerating inputs, fence outcomes, checkpoints,
//!   and capture overhead).
//! - Real Apple Metal 4 (`NativeGpuDriver`) 3-phase capture-and-restore on an **odd tile**
//!   (`total_lanes = 19`, `workgroup_size = [8, 1, 1]`, `odd_tile_tail = 3`, 2 compute stages):
//!   normal no-readback (`0 B` readback, `0` capture syncs) -> explicit diagnostic capture
//!   (exact extra bytes & sync barriers) -> restored no-readback (`0 B`, `0` syncs).
//! - First-divergence slicing pinpointing **one mutated lane inside the odd tail tile**
//!   (stage 1, lane `17`, tile `2`, lane-in-tile `1`, `is_odd_tile_tail = true`, repro window `[16, 19)`).
//! - Replay of a **cancelled submission** via `GpuExecutionSession::cancel_submission`
//!   (readback refused with `AbandonedGeneration`; forged leaked output rejected).
//! - Strict separation of `ExactDeviceReplay`, `ScalarSemantic`, and `ToleranceBased`.
//! - Honest certification guard: `CpuOracle` returns `Inconclusive` for `DeviceTiming`
//!   and `DriverFault` even with zero lane differences.
//! - Integrity/schema/path-leak negative controls.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

use slime_gpu::backend::{DispatchMode, GpuBackendDriver, GpuExecutionSession};
use slime_gpu::capabilities::{
    FeatureRequest, GpuBackendKind, GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuFeatureFlags,
};
use slime_gpu::device_replay::{
    run_capture_and_restore_no_readback, slice_first_divergence, ulp_distance_f32,
    verify_device_replay, CaptureOverhead, CaptureStageSpec, CertificationTarget,
    DeviceReplayRecord, DiagnosticCheckpoint, DispatchShape, ExecutionPlan, FenceOutcome,
    FenceOutcomeRecord, LaneElemKind, PlanStage, PlannedBuffer, PrecisionMode, RecordedInput,
    ReplayBackend, ReplayMode, ReplayPrecision, ReplayVerdict,
};
use slime_gpu::error::{GpuError, GpuErrorKind};
use slime_gpu::exclusivity::GpuAccessMode;
use slime_gpu::hash::sha256_hex;
use slime_gpu::native_rt::NativeGpuDriver;
use slime_gpu::resources::{
    BufferDesc, BufferUsage, ByteSpan, MemoryKind, QueueId, SubmissionBinding, SubresourceSpan,
};

const STAGE0_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;
kernel void stage0_scale(
    device const float* inp [[buffer(0)]],
    device float* mid [[buffer(1)]],
    uint gid [[thread_position_in_grid]]) {
    if (gid < 19u) {
        mid[gid] = inp[gid] * 2.0f + 1.0f;
    }
}
"#;

const STAGE1_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;
kernel void stage1_bias(
    device const float* mid [[buffer(0)]],
    device float* out [[buffer(1)]],
    uint gid [[thread_position_in_grid]]) {
    if (gid < 19u) {
        out[gid] = mid[gid] * 0.5f + 3.0f;
    }
}
"#;

fn f32_bytes(vals: &[f32]) -> Vec<u8> {
    vals.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn bytes_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn regen_odd_input(gen_id: &str, seed: u64, params: &str) -> Result<Vec<u8>, GpuError> {
    if gen_id != "t05_ramp_f32" {
        return Err(GpuError::new(GpuErrorKind::Validation, "unknown generator"));
    }
    let count: usize = params
        .strip_prefix("n=")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| GpuError::new(GpuErrorKind::Validation, "bad regen params"))?;
    let vals: Vec<f32> = (0..count)
        .map(|i| ((seed as usize + i) as f32) * 0.25 - 1.5)
        .collect();
    Ok(f32_bytes(&vals))
}

fn cpu_oracle_info() -> GpuDeviceInfo {
    GpuDeviceInfo {
        backend: GpuBackendKind::CpuOracle,
        device_name: "CPU Reference Oracle".into(),
        vendor: "Slime".into(),
        vendor_id: 0,
        device_id: 0,
        architecture: "scalar".into(),
        driver_version: "1.0".into(),
        device_class: GpuDeviceClass::SoftwareCpu,
        limits: GpuDeviceLimits::default(),
        features: GpuFeatureFlags::NONE,
    }
}

fn physical_gpu_info_stub() -> GpuDeviceInfo {
    GpuDeviceInfo {
        backend: GpuBackendKind::Metal,
        device_name: "Test Physical Metal GPU".into(),
        vendor: "Apple".into(),
        vendor_id: 4203,
        device_id: 1,
        architecture: "apple9".into(),
        driver_version: "Metal 4".into(),
        device_class: GpuDeviceClass::IntegratedGpu,
        limits: GpuDeviceLimits::default(),
        features: GpuFeatureFlags::ASYNC_READBACK.union(GpuFeatureFlags::TIMESTAMP_QUERY),
    }
}

fn sample_record(backend_info: &GpuDeviceInfo, s1_vals: &[f32]) -> DeviceReplayRecord {
    let input_bytes = regen_odd_input("t05_ramp_f32", 7, "n=19").unwrap();
    let inputs_f32 = bytes_f32(&input_bytes);
    let s0_vals: Vec<f32> = inputs_f32.iter().map(|&x| x * 2.0 + 1.0).collect();
    let s0_bytes = f32_bytes(&s0_vals);
    let s1_bytes = f32_bytes(s1_vals);
    let shape = DispatchShape::direct([8, 1, 1], [19, 1, 1]).unwrap();
    assert_eq!(shape.total_lanes, 19);
    assert_eq!(shape.odd_tile_tail, 3);
    assert_eq!(shape.dispatch_mode.workgroups(), [3, 1, 1]);

    let s0_sha = sha256_hex(STAGE0_MSL.as_bytes());
    let s1_sha = sha256_hex(STAGE1_MSL.as_bytes());
    DeviceReplayRecord {
        graph_name: "odd_tile_two_stage".into(),
        graph_sha256: sha256_hex(b"odd_tile_two_stage:v1"),
        build_id: "t05-test-build".into(),
        backend: ReplayBackend::from_device_info(backend_info),
        precision: ReplayPrecision::exact_portable(s1_sha.clone()),
        shape,
        plan: ExecutionPlan {
            stages: vec![
                PlanStage {
                    index: 0,
                    name: "stage0_scale".into(),
                    entry_name: "stage0_scale".into(),
                    shader_sha256: s0_sha,
                    workgroup_size: [8, 1, 1],
                    buffer_bindings: vec!["inp".into(), "mid".into()],
                },
                PlanStage {
                    index: 1,
                    name: "stage1_bias".into(),
                    entry_name: "stage1_bias".into(),
                    shader_sha256: s1_sha,
                    workgroup_size: [8, 1, 1],
                    buffer_bindings: vec!["mid".into(), "out".into()],
                },
            ],
            resident_buffers: vec![
                PlannedBuffer { label: "inp".into(), byte_size: 76, resident_only: true },
                PlannedBuffer { label: "mid".into(), byte_size: 76, resident_only: true },
                PlannedBuffer { label: "out".into(), byte_size: 76, resident_only: true },
            ],
            normal_readback_bytes: 0,
            normal_sync_points: 0,
        },
        inputs: vec![
            RecordedInput::regenerator("odd_input", "t05_ramp_f32", 7, "n=19", &input_bytes).unwrap(),
        ],
        fence_outcomes: vec![
            FenceOutcomeRecord {
                submission_id: 1,
                queue_id: 0,
                epoch: 1,
                fence_value: 1,
                outcome: FenceOutcome::Completed,
                gpu_ns: backend_info.is_physical_hardware().then_some(1200),
                sync_barrier_inserted: true,
                detail: "stage0_scale".into(),
            },
            FenceOutcomeRecord {
                submission_id: 2,
                queue_id: 0,
                epoch: 1,
                fence_value: 2,
                outcome: FenceOutcome::Completed,
                gpu_ns: backend_info.is_physical_hardware().then_some(1400),
                sync_barrier_inserted: true,
                detail: "stage1_bias".into(),
            },
        ],
        checkpoints: vec![
            DiagnosticCheckpoint::completed_with_bytes(
                0,
                "stage0_mid",
                "mid",
                0,
                LaneElemKind::F32,
                &s0_bytes,
                true,
                1,
            )
            .unwrap(),
            DiagnosticCheckpoint::completed_with_bytes(
                1,
                "stage1_out",
                "out",
                0,
                LaneElemKind::F32,
                &s1_bytes,
                true,
                2,
            )
            .unwrap(),
        ],
        capture_overhead: CaptureOverhead {
            capture_enabled: true,
            normal_readback_bytes: 0,
            normal_sync_points: 0,
            capture_readback_bytes: 152,
            capture_staging_bytes: 152,
            capture_sync_barriers: 2,
            extra_readback_bytes: 152,
            extra_staging_bytes: 152,
            extra_sync_barriers: 2,
            restored_readback_bytes: Some(0),
            restored_sync_points: Some(0),
            no_readback_restored: true,
        },
    }
}

fn expected_s1() -> Vec<f32> {
    let inp = bytes_f32(&regen_odd_input("t05_ramp_f32", 7, "n=19").unwrap());
    inp.iter().map(|&x| (x * 2.0 + 1.0) * 0.5 + 3.0).collect()
}

#[test]
fn odd_tile_single_lane_divergence_slice_and_roundtrip() {
    let gpu = physical_gpu_info_stub();
    let exp_vals = expected_s1();
    let mut act_vals = exp_vals.clone();
    // Mutate exactly one lane in the trailing odd tile: tile 2 ([16, 19)), lane-in-tile 1 => global lane 17.
    let orig_bits = act_vals[17].to_bits();
    act_vals[17] = f32::from_bits(orig_bits + 3);

    let expected = sample_record(&gpu, &exp_vals);
    let actual = sample_record(&gpu, &act_vals);

    // Roundtrip canonical JSON envelope cleanly and verify regenerator.
    let encoded = expected.encode_json().unwrap();
    let decoded = DeviceReplayRecord::decode_json(&encoded).unwrap();
    assert_eq!(decoded, expected);
    assert_eq!(
        decoded.inputs[0].materialize(&regen_odd_input).unwrap(),
        regen_odd_input("t05_ramp_f32", 7, "n=19").unwrap()
    );

    let slice = slice_first_divergence(&expected, &actual)
        .unwrap()
        .expect("expected lane 17 divergence");
    assert_eq!(slice.stage_index, 1);
    assert_eq!(slice.checkpoint_label, "stage1_out");
    assert_eq!(slice.global_lane, 17);
    assert_eq!(slice.tile_index, 2);
    assert_eq!(slice.lane_in_tile, 1);
    assert!(slice.is_odd_tile_tail);
    assert_eq!(slice.repro_window_lanes, [16, 19]);
    assert_eq!(slice.expected_bits_hex, format!("0x{orig_bits:08x}"));
    assert_eq!(slice.actual_bits_hex, format!("0x{:08x}", orig_bits + 3));
    assert_eq!(slice.ulp_distance, Some(3));
    assert_eq!(slice.input_refs, vec!["odd_input".to_string()]);

    // Exact replay and scalar semantic both fail on the 3-ULP drift.
    let exact_rep = verify_device_replay(
        &expected,
        &actual,
        ReplayMode::ExactDeviceReplay,
        CertificationTarget::LaneValues,
    )
    .unwrap();
    assert_eq!(exact_rep.verdict, ReplayVerdict::Failed);
    let scalar_rep = verify_device_replay(
        &expected,
        &actual,
        ReplayMode::ScalarSemantic,
        CertificationTarget::LaneValues,
    )
    .unwrap();
    assert_eq!(scalar_rep.verdict, ReplayVerdict::Failed);

    // Tolerance-based check passes ONLY when within declared ULP + abs_err,
    // and NEVER certifies exact device replay, timing, or driver faults.
    let tol_pass = verify_device_replay(
        &expected,
        &actual,
        ReplayMode::ToleranceBased {
            max_ulps: 4,
            max_abs_err: 1e-5,
        },
        CertificationTarget::LaneValues,
    )
    .unwrap();
    assert_eq!(tol_pass.verdict, ReplayVerdict::Passed);
    assert_eq!(tol_pass.max_observed_ulps, 3);
    assert!(!tol_pass.certifies_device_timing);
    assert!(!tol_pass.certifies_driver_fault);

    let tol_fail = verify_device_replay(
        &expected,
        &actual,
        ReplayMode::ToleranceBased {
            max_ulps: 2,
            max_abs_err: 1e-5,
        },
        CertificationTarget::LaneValues,
    )
    .unwrap();
    assert_eq!(tol_fail.verdict, ReplayVerdict::Failed);
}

#[test]
fn cpu_oracle_cannot_certify_device_timing_or_driver_fault() {
    let vals = expected_s1();
    let cpu = cpu_oracle_info();
    let gpu = physical_gpu_info_stub();
    let cpu_rec = sample_record(&cpu, &vals);
    let gpu_rec = sample_record(&gpu, &vals);

    // Zero lane diffs passes ScalarSemantic.
    let scalar = verify_device_replay(
        &gpu_rec,
        &cpu_rec,
        ReplayMode::ScalarSemantic,
        CertificationTarget::LaneValues,
    )
    .unwrap();
    assert_eq!(scalar.verdict, ReplayVerdict::Passed);
    assert!(scalar.first_divergence.is_none());
    assert!(!scalar.certifies_device_timing);
    assert!(!scalar.certifies_driver_fault);

    // CPU comparison MUST return Inconclusive for timing and driver fault.
    for target in [CertificationTarget::DeviceTiming, CertificationTarget::DriverFault] {
        let rep = verify_device_replay(&gpu_rec, &cpu_rec, ReplayMode::ExactDeviceReplay, target)
            .unwrap();
        assert_eq!(rep.verdict, ReplayVerdict::Inconclusive);
        assert!(!rep.certifies_device_timing);
        assert!(!rep.certifies_driver_fault);
    }

    // Even on real GPU pair, ToleranceBased MUST return Inconclusive for timing/driver fault.
    let tol_timing = verify_device_replay(
        &gpu_rec,
        &gpu_rec,
        ReplayMode::ToleranceBased {
            max_ulps: 1,
            max_abs_err: 1e-5,
        },
        CertificationTarget::DeviceTiming,
    )
    .unwrap();
    assert_eq!(tol_timing.verdict, ReplayVerdict::Inconclusive);

    // Real GPU exact replay with hardware gpu_ns CAN certify device timing.
    let hw_timing = verify_device_replay(
        &gpu_rec,
        &gpu_rec,
        ReplayMode::ExactDeviceReplay,
        CertificationTarget::DeviceTiming,
    )
    .unwrap();
    assert_eq!(hw_timing.verdict, ReplayVerdict::Passed);
    assert!(hw_timing.certifies_device_timing);
}

#[test]
fn cancelled_submission_replay_and_leaked_output_rejection() {
    let info = physical_gpu_info_stub();
    let driver = MockAsyncDriver {
        info: info.clone(),
        next_fence: 1,
        buffers: std::collections::BTreeMap::new(),
    };
    let mut session = GpuExecutionSession::new(
        driver,
        1024 * 1024,
        FeatureRequest {
            required: GpuFeatureFlags::ASYNC_READBACK,
            optional: GpuFeatureFlags::NONE,
        },
    )
    .unwrap();
    let buf = session
        .create_buffer(BufferDesc {
            label: "cancelled_out".into(),
            byte_size: 76,
            usage: BufferUsage::STORAGE.union(BufferUsage::MAP_READ),
            memory: MemoryKind::DeviceLocal,
        })
        .unwrap();
    let pipe = session.compile_pipeline("noop", [8, 1, 1], b"noop").unwrap();
    let sub = session
        .dispatch(
            QueueId(0),
            pipe,
            DispatchMode::Direct([3, 1, 1]),
            &[SubmissionBinding {
                buffer: buf,
                span: SubresourceSpan::Bytes(ByteSpan::whole(76)),
                group: 0,
                binding: 0,
                access: GpuAccessMode::ReadWrite,
            }],
            &[],
            false,
            true, // async so submission remains in-flight
        )
        .unwrap();
    let ticket = session
        .begin_async_readback(sub, buf, ByteSpan::whole(76))
        .unwrap();
    let cancel_report = session.cancel_submission(sub).unwrap();
    assert_eq!(cancel_report.submission, sub);
    assert_eq!(cancel_report.invalidated_readbacks, 1);

    // Cancelled submission MUST reject readback with AbandonedGeneration.
    let err = session.wait_readback(ticket).unwrap_err();
    assert_eq!(err.kind, GpuErrorKind::AbandonedGeneration);

    let mut cancelled_rec = sample_record(&info, &expected_s1());
    cancelled_rec.fence_outcomes = vec![FenceOutcomeRecord {
        submission_id: sub.id,
        queue_id: sub.fence.queue.0,
        epoch: sub.fence.epoch.0,
        fence_value: sub.fence.value,
        outcome: FenceOutcome::Cancelled,
        gpu_ns: None,
        sync_barrier_inserted: false,
        detail: "cancelled_by_host".into(),
    }];
    cancelled_rec.checkpoints = vec![DiagnosticCheckpoint::cancelled_no_output(
        0,
        "cancelled_stage",
        "cancelled_out",
        0,
        19,
        LaneElemKind::F32,
        sub.id,
    )
    .unwrap()];

    // Replaying identical cancelled record passes and reports cancelled_submissions_verified == 1.
    let roundtrip = DeviceReplayRecord::decode_json(&cancelled_rec.encode_json().unwrap()).unwrap();
    let ok = verify_device_replay(
        &cancelled_rec,
        &roundtrip,
        ReplayMode::ExactDeviceReplay,
        CertificationTarget::LaneValues,
    )
    .unwrap();
    assert_eq!(ok.verdict, ReplayVerdict::Passed);
    assert_eq!(ok.cancelled_submissions_verified, 1);

    // Forged candidate leaking output bytes for a cancelled submission MUST fail.
    let mut leaked = cancelled_rec.clone();
    leaked.checkpoints[0].bytes_hex = Some("00000000".repeat(19));
    leaked.checkpoints[0].data_sha256 = sha256_hex(&[0u8; 76]);
    let bad = verify_device_replay(
        &cancelled_rec,
        &leaked,
        ReplayMode::ExactDeviceReplay,
        CertificationTarget::LaneValues,
    )
    .unwrap();
    assert_eq!(bad.verdict, ReplayVerdict::Failed);
    assert!(bad.first_divergence.is_some());

    // Forged candidate claiming completed gpu_ns on a cancelled fence MUST fail.
    let mut fake_timing = cancelled_rec.clone();
    fake_timing.fence_outcomes[0].gpu_ns = Some(500);
    let bad_t = verify_device_replay(
        &cancelled_rec,
        &fake_timing,
        ReplayMode::ExactDeviceReplay,
        CertificationTarget::LaneValues,
    )
    .unwrap();
    assert_eq!(bad_t.verdict, ReplayVerdict::Failed);
}

#[test]
fn tamper_and_strict_decode_negative_controls() {
    let rec = sample_record(&physical_gpu_info_stub(), &expected_s1());
    let json = rec.encode_json().unwrap();

    // Tampered payload SHA-256 rejected.
    let bad_sha = json.replace(&rec.graph_name, "tampered_graph_name");
    assert!(DeviceReplayRecord::decode_json(&bad_sha).is_err());

    // Trailing garbage rejected.
    assert!(DeviceReplayRecord::decode_json(&format!("{json} trailing")).is_err());

    // Unknown precision mode / non-zero exact max_ulps rejected.
    let mut bad_prec = rec.clone();
    bad_prec.precision.mode = PrecisionMode::ExactPortable;
    bad_prec.precision.max_ulps = 2;
    assert!(bad_prec.encode_json().is_err());

    // Host path leak rejected.
    let mut bad_path = rec.clone();
    bad_path.build_id = "/Users/example/slime".into();
    assert!(bad_path.encode_json().is_err());

    // Wrong regenerator seed fails digest check.
    let mut bad_regen = rec.clone();
    bad_regen.inputs[0] = RecordedInput::Regenerator {
        name: "odd_input".into(),
        generator_id: "t05_ramp_f32".into(),
        seed: 99,
        params: "n=19".into(),
        byte_len: 76,
        sha256: sha256_hex(&regen_odd_input("t05_ramp_f32", 7, "n=19").unwrap()),
    };
    assert!(bad_regen.inputs[0].materialize(&regen_odd_input).is_err());

    // Signed zero and NaN/Inf ULP rules.
    assert_eq!(ulp_distance_f32(-0.0, 0.0), Some(0));
    assert_eq!(ulp_distance_f32(f32::NAN, 1.0), None);
    assert_eq!(ulp_distance_f32(f32::INFINITY, f32::NEG_INFINITY), None);
    assert_eq!(ulp_distance_f32(f32::INFINITY, f32::INFINITY), Some(0));
    assert_eq!(ulp_distance_f32(f32::from_bits(0x8000_0001), f32::from_bits(1)), Some(2));
}

#[test]
fn round2_fail_closed_keys_paths_timing_nan_and_truncated_odd_tile() {
    let gpu = physical_gpu_info_stub();
    let exp_vals = expected_s1();
    let rec = sample_record(&gpu, &exp_vals);
    let json = rec.encode_json().unwrap();

    // 1. Unauthenticated extra keys rejected on envelope and record.
    let extra_env = json.replace(
        "\"magic\":\"SLMDEVR1\"",
        "\"extra_note\":\"/Users/alice/secret\",\"magic\":\"SLMDEVR1\"",
    );
    assert!(DeviceReplayRecord::decode_json(&extra_env).is_err());
    let extra_rec = json.replace(
        "\"graph_name\":\"odd_tile_two_stage\"",
        "\"spoofed_field\":\"tampered\",\"graph_name\":\"odd_tile_two_stage\"",
    );
    assert!(DeviceReplayRecord::decode_json(&extra_rec).is_err());

    // 2. Host paths rejected across all free-text fields.
    let leak = "err at /Users/alice/secret.slime:42";
    let mut p = rec.clone(); p.fence_outcomes[0].detail = leak.into(); assert!(p.validate_structural().is_err());
    let mut p = rec.clone(); p.backend.device_name = leak.into(); assert!(p.validate_structural().is_err());
    let mut p = rec.clone(); p.backend.driver_version = leak.into(); assert!(p.validate_structural().is_err());
    let mut p = rec.clone(); p.backend.vendor = leak.into(); assert!(p.validate_structural().is_err());
    let mut p = rec.clone(); p.backend.architecture = leak.into(); assert!(p.validate_structural().is_err());
    let mut p = rec.clone(); p.backend.device_fingerprint = leak.into(); assert!(p.validate_structural().is_err());
    let mut p = rec.clone(); p.precision.math_mode = leak.into(); assert!(p.validate_structural().is_err());
    let mut p = rec.clone(); p.plan.stages[0].entry_name = leak.into(); assert!(p.validate_structural().is_err());
    let mut p = rec.clone(); p.plan.stages[0].buffer_bindings[0] = leak.into(); assert!(p.validate_structural().is_err());
    let mut p = rec.clone(); p.plan.resident_buffers[0].label = leak.into(); assert!(p.validate_structural().is_err());

    // 3. DeviceTiming with zero hardware timestamps MUST return Inconclusive.
    let mut no_ts = rec.clone();
    for f in &mut no_ts.fence_outcomes {
        f.gpu_ns = None;
    }
    let rep_no_ts = verify_device_replay(
        &no_ts,
        &no_ts,
        ReplayMode::ExactDeviceReplay,
        CertificationTarget::DeviceTiming,
    )
    .unwrap();
    assert_eq!(rep_no_ts.verdict, ReplayVerdict::Inconclusive);
    assert!(!rep_no_ts.certifies_device_timing);

    // 4. ToleranceBased fails closed on NaN, negative, and infinite max_abs_err.
    let mut drifted_vals = exp_vals.clone();
    drifted_vals[0] = f32::from_bits(drifted_vals[0].to_bits() + 1);
    let drifted = sample_record(&gpu, &drifted_vals);
    for bad_err in [f64::NAN, -1.0, f64::INFINITY] {
        assert!(verify_device_replay(
            &rec,
            &drifted,
            ReplayMode::ToleranceBased { max_ulps: 4, max_abs_err: bad_err },
            CertificationTarget::LaneValues,
        )
        .is_err());
    }

    // 5. Truncated checkpoint at odd-tile boundary reports is_odd_tile_tail == true.
    let mut trunc = rec.clone();
    let full_bytes = trunc.checkpoints[1].decode_bytes().unwrap().unwrap();
    trunc.checkpoints[1] = DiagnosticCheckpoint::completed_with_bytes(
        1,
        "stage1_out",
        "out",
        0,
        LaneElemKind::F32,
        &full_bytes[..16 * 4],
        true,
        2,
    )
    .unwrap();
    let slice = slice_first_divergence(&rec, &trunc).unwrap().unwrap();
    assert_eq!(slice.global_lane, 16);
    assert_eq!(slice.tile_index, 2);
    assert_eq!(slice.lane_in_tile, 0);
    assert!(slice.is_odd_tile_tail);
    assert_eq!(slice.repro_window_lanes, [16, 19]);
}

#[cfg(target_os = "macos")]
#[test]
fn real_metal_odd_tile_capture_and_restore_no_readback() {
    let rt = find_metal_runtime();
    let driver = NativeGpuDriver::spawn(&rt).expect("spawn slime_gpu_metal");
    let mut sess = GpuExecutionSession::new(
        driver,
        64 * 1024 * 1024,
        FeatureRequest {
            required: GpuFeatureFlags::ASYNC_READBACK.union(GpuFeatureFlags::TIMESTAMP_QUERY),
            optional: GpuFeatureFlags::NONE,
        },
    )
    .expect("open Metal session");
    let info = sess.device_info().clone();
    assert_eq!(info.backend, GpuBackendKind::Metal);
    assert!(info.device_class.is_physical_gpu());

    let input_bytes = regen_odd_input("t05_ramp_f32", 7, "n=19").unwrap();
    let nbytes = input_bytes.len() as u64;
    let inp = sess
        .create_buffer(BufferDesc {
            label: "inp".into(),
            byte_size: nbytes,
            usage: BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::DeviceLocal,
        })
        .unwrap();
    let mid = sess
        .create_buffer(BufferDesc {
            label: "mid".into(),
            byte_size: nbytes,
            usage: BufferUsage::STORAGE.union(BufferUsage::MAP_READ),
            memory: MemoryKind::DeviceLocal,
        })
        .unwrap();
    let out = sess
        .create_buffer(BufferDesc {
            label: "out".into(),
            byte_size: nbytes,
            usage: BufferUsage::STORAGE.union(BufferUsage::MAP_READ),
            memory: MemoryKind::DeviceLocal,
        })
        .unwrap();
    sess.write_buffer(inp, 0, &input_bytes).unwrap();

    let p0 = sess
        .compile_pipeline("stage0_scale", [8, 1, 1], STAGE0_MSL.as_bytes())
        .unwrap();
    let p1 = sess
        .compile_pipeline("stage1_bias", [8, 1, 1], STAGE1_MSL.as_bytes())
        .unwrap();

    let stages = vec![
        CaptureStageSpec {
            label: "stage0_mid".into(),
            entry_name: "stage0_scale".into(),
            shader_sha256: sha256_hex(STAGE0_MSL.as_bytes()),
            pipeline_id: p0,
            workgroup_size: [8, 1, 1],
            dispatch_mode: DispatchMode::Direct([3, 1, 1]),
            bindings: vec![
                SubmissionBinding {
                    buffer: inp,
                    span: SubresourceSpan::Bytes(ByteSpan::whole(nbytes)),
                    group: 0,
                    binding: 0,
                    access: GpuAccessMode::Read,
                },
                SubmissionBinding {
                    buffer: mid,
                    span: SubresourceSpan::Bytes(ByteSpan::whole(nbytes)),
                    group: 0,
                    binding: 1,
                    access: GpuAccessMode::ReadWrite,
                },
            ],
            binding_labels: vec!["inp".into(), "mid".into()],
            checkpoint_buffer: mid,
            checkpoint_buffer_label: "mid".into(),
            checkpoint_span: ByteSpan::whole(nbytes),
            elem_kind: LaneElemKind::F32,
        },
        CaptureStageSpec {
            label: "stage1_out".into(),
            entry_name: "stage1_bias".into(),
            shader_sha256: sha256_hex(STAGE1_MSL.as_bytes()),
            pipeline_id: p1,
            workgroup_size: [8, 1, 1],
            dispatch_mode: DispatchMode::Direct([3, 1, 1]),
            bindings: vec![
                SubmissionBinding {
                    buffer: mid,
                    span: SubresourceSpan::Bytes(ByteSpan::whole(nbytes)),
                    group: 0,
                    binding: 0,
                    access: GpuAccessMode::Read,
                },
                SubmissionBinding {
                    buffer: out,
                    span: SubresourceSpan::Bytes(ByteSpan::whole(nbytes)),
                    group: 0,
                    binding: 1,
                    access: GpuAccessMode::ReadWrite,
                },
            ],
            binding_labels: vec!["mid".into(), "out".into()],
            checkpoint_buffer: out,
            checkpoint_buffer_label: "out".into(),
            checkpoint_span: ByteSpan::whole(nbytes),
            elem_kind: LaneElemKind::F32,
        },
    ];

    let captured = run_capture_and_restore_no_readback(&mut sess, QueueId(0), &stages, true)
        .expect("3-phase Metal capture and restore");
    let ov = captured.overhead;
    println!(
        "T05_METAL_CAPTURE device={} arch={} driver={} normal_rb={} capture_rb={} extra_rb={} extra_staging={} extra_syncs={} restored_rb={:?} restored_syncs={:?} no_readback_restored={}",
        info.device_name,
        info.architecture,
        info.driver_version,
        ov.normal_readback_bytes,
        ov.capture_readback_bytes,
        ov.extra_readback_bytes,
        ov.extra_staging_bytes,
        ov.extra_sync_barriers,
        ov.restored_readback_bytes,
        ov.restored_sync_points,
        ov.no_readback_restored
    );
    assert_eq!(ov.normal_readback_bytes, 0);
    assert_eq!(ov.normal_sync_points, 0);
    assert_eq!(ov.capture_readback_bytes, 152);
    assert_eq!(ov.extra_readback_bytes, 152);
    assert_eq!(ov.extra_staging_bytes, 152);
    assert_eq!(ov.extra_sync_barriers, 2);
    assert_eq!(ov.restored_readback_bytes, Some(0));
    assert_eq!(ov.restored_sync_points, Some(0));
    assert!(ov.no_readback_restored);

    let shape = DispatchShape::direct([8, 1, 1], [19, 1, 1]).unwrap();
    let gpu_ns_summary: Vec<Option<u64>> = captured.fence_outcomes.iter().map(|f| f.gpu_ns).collect();
    println!("T05_METAL_TIMINGS gpu_ns={gpu_ns_summary:?}");
    let rec = DeviceReplayRecord {
        graph_name: "odd_tile_two_stage_metal".into(),
        graph_sha256: sha256_hex(b"odd_tile_two_stage_metal:v1"),
        build_id: "t05-metal-live".into(),
        backend: ReplayBackend::from_device_info(&info),
        precision: ReplayPrecision::exact_portable(sha256_hex(STAGE1_MSL.as_bytes())),
        shape,
        plan: ExecutionPlan {
            stages: vec![
                PlanStage {
                    index: 0,
                    name: "stage0_mid".into(),
                    entry_name: "stage0_scale".into(),
                    shader_sha256: sha256_hex(STAGE0_MSL.as_bytes()),
                    workgroup_size: [8, 1, 1],
                    buffer_bindings: vec!["inp".into(), "mid".into()],
                },
                PlanStage {
                    index: 1,
                    name: "stage1_out".into(),
                    entry_name: "stage1_bias".into(),
                    shader_sha256: sha256_hex(STAGE1_MSL.as_bytes()),
                    workgroup_size: [8, 1, 1],
                    buffer_bindings: vec!["mid".into(), "out".into()],
                },
            ],
            resident_buffers: vec![
                PlannedBuffer { label: "inp".into(), byte_size: 76, resident_only: true },
                PlannedBuffer { label: "mid".into(), byte_size: 76, resident_only: true },
                PlannedBuffer { label: "out".into(), byte_size: 76, resident_only: true },
            ],
            normal_readback_bytes: 0,
            normal_sync_points: 0,
        },
        inputs: vec![
            RecordedInput::regenerator("odd_input", "t05_ramp_f32", 7, "n=19", &input_bytes).unwrap(),
        ],
        fence_outcomes: captured.fence_outcomes,
        checkpoints: captured.checkpoints,
        capture_overhead: ov,
    };
    let wire = rec.encode_json().unwrap();
    let rt_rec = DeviceReplayRecord::decode_json(&wire).unwrap();
    assert_eq!(rt_rec, rec);

    // Compare real Metal output against independent scalar expected values.
    let exp_metal_s1 = expected_s1();
    let got_s1 = bytes_f32(&rec.checkpoints[1].decode_bytes().unwrap().unwrap());
    assert_eq!(got_s1, exp_metal_s1);

    // Mutate lane 18 (final odd-tile lane) and confirm divergence slicing pins it down.
    let mut bad = rec.clone();
    let mut mutated = bad.checkpoints[1].decode_bytes().unwrap().unwrap();
    let w18 = u32::from_le_bytes([mutated[72], mutated[73], mutated[74], mutated[75]]);
    mutated[72..76].copy_from_slice(&(w18 ^ 1).to_le_bytes());
    bad.checkpoints[1] = DiagnosticCheckpoint::completed_with_bytes(
        1,
        "stage1_out",
        "out",
        0,
        LaneElemKind::F32,
        &mutated,
        true,
        bad.checkpoints[1].submission_id,
    )
    .unwrap();
    let div = slice_first_divergence(&rec, &bad).unwrap().unwrap();
    assert_eq!(div.stage_index, 1);
    assert_eq!(div.global_lane, 18);
    assert_eq!(div.tile_index, 2);
    assert_eq!(div.lane_in_tile, 2);
    assert!(div.is_odd_tile_tail);
    assert_eq!(div.repro_window_lanes, [16, 19]);
    println!(
        "T05_ODD_TILE_SLICE stage={} lane={} tile={} lane_in_tile={} odd_tail={} window={:?} exp={} act={} ulp={:?}",
        div.stage_index,
        div.global_lane,
        div.tile_index,
        div.lane_in_tile,
        div.is_odd_tile_tail,
        div.repro_window_lanes,
        div.expected_bits_hex,
        div.actual_bits_hex,
        div.ulp_distance
    );

    if let Ok(out_path) = std::env::var("SLIME_T05_DUMP_JSON") {
        std::fs::write(out_path, wire).unwrap();
    }
}

#[cfg(target_os = "macos")]
fn find_metal_runtime() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_GPU_METAL") {
        let path = PathBuf::from(p);
        if path.exists() {
            return path;
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let built = root.join("target/slime-rt-gpu/slime_gpu_metal");
    if !built.exists() {
        let status = Command::new("bash")
            .arg(root.join("runtime/slime-rt-gpu/build.sh"))
            .status()
            .expect("build runtime");
        assert!(status.success());
    }
    built
}

struct MockAsyncDriver {
    info: GpuDeviceInfo,
    next_fence: u64,
    buffers: std::collections::BTreeMap<u32, Vec<u8>>,
}

impl GpuBackendDriver for MockAsyncDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }
    fn alloc_buffer(&mut self, driver_id: u32, desc: &BufferDesc) -> Result<(), GpuError> {
        self.buffers.insert(driver_id, vec![0u8; desc.byte_size as usize]);
        Ok(())
    }
    fn release_buffer(&mut self, driver_id: u32) -> Result<(), GpuError> {
        self.buffers.remove(&driver_id);
        Ok(())
    }
    fn write_buffer(&mut self, driver_id: u32, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        let buf = self.buffers.get_mut(&driver_id).unwrap();
        let start = offset as usize;
        buf[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }
    fn read_buffer(&mut self, driver_id: u32, offset: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        let buf = self.buffers.get(&driver_id).unwrap();
        let start = offset as usize;
        Ok(buf[start..start + len as usize].to_vec())
    }
    fn compile_pipeline(
        &mut self,
        pipeline_id: u32,
        entry_name: &str,
        workgroup_size: [u32; 3],
        _shader_bytes: &[u8],
    ) -> Result<slime_gpu::backend::CompiledPipelineInfo, GpuError> {
        Ok(slime_gpu::backend::CompiledPipelineInfo {
            pipeline_id,
            entry_name: entry_name.into(),
            workgroup_size,
        })
    }
    fn submit_dispatch(
        &mut self,
        _queue: QueueId,
        _pipeline_id: u32,
        _mode: DispatchMode,
        _bindings: &[(u32, u64)],
        _wait_fences: &[u64],
        _record_timestamps: bool,
        _async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        let f = self.next_fence;
        self.next_fence += 1;
        Ok((f, None))
    }
    fn poll_fence(
        &mut self,
        _fence: u64,
    ) -> Result<slime_gpu::backend::AsyncPollStatus<Option<u64>>, GpuError> {
        Ok(slime_gpu::backend::AsyncPollStatus::Pending)
    }
    fn wait_fence(&mut self, _fence: u64) -> Result<Option<u64>, GpuError> {
        Ok(None)
    }
    fn recover_device(&mut self) -> Result<(), GpuError> {
        Ok(())
    }
}
