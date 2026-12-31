//! Blind adversarial review tests for Order T05 (`helium-maple`).
//!
//! Written before inspecting the author's `t05_device_replay.rs` or
//! `t05_device_case.rs` test files.

#![allow(clippy::unwrap_used)]

use slime_gpu::backend::{
    AsyncPollStatus, CompiledPipelineInfo, DispatchMode, GpuBackendDriver, GpuExecutionSession,
};
use slime_gpu::capabilities::{
    FeatureRequest, GpuBackendKind, GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuFeatureFlags,
};
use slime_gpu::device_replay::{
    slice_first_divergence, ulp_distance_f32, verify_device_replay, CaptureOverhead,
    CertificationTarget, DeviceReplayRecord, DiagnosticCheckpoint, DispatchShape, ExecutionPlan,
    FenceOutcome, FenceOutcomeRecord, LaneElemKind, PlanStage, PlannedBuffer, PrecisionMode,
    RecordedInput, ReplayBackend, ReplayMode, ReplayPrecision, ReplayVerdict,
};
use slime_gpu::error::{GpuError, GpuErrorKind};
use slime_gpu::exclusivity::GpuAccessMode;
use slime_gpu::hash::sha256_hex;
use slime_gpu::resources::{
    BufferDesc, BufferUsage, ByteSpan, MemoryKind, QueueId, SubmissionBinding, SubresourceSpan,
};
use std::collections::BTreeMap;

fn real_metal_info() -> GpuDeviceInfo {
    GpuDeviceInfo {
        backend: GpuBackendKind::Metal,
        device_name: "Apple M5 Max".into(),
        vendor: "Apple".into(),
        vendor_id: 0x106b,
        device_id: 0x0500,
        architecture: "apple9".into(),
        driver_version: "Metal 4".into(),
        device_class: GpuDeviceClass::IntegratedGpu,
        limits: GpuDeviceLimits::default(),
        features: GpuFeatureFlags::ASYNC_READBACK.union(GpuFeatureFlags::TIMESTAMP_QUERY),
    }
}

fn f32_bytes(vals: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 4);
    for &v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn sample_record(backend: ReplayBackend, gpu_ns: Option<u64>, lanes: &[f32]) -> DeviceReplayRecord {
    let shader_sha = sha256_hex(b"kernel_v1");
    let shape = DispatchShape::direct([8, 1, 1], [lanes.len() as u32, 1, 1]).unwrap();
    let bytes = f32_bytes(lanes);
    let cp = DiagnosticCheckpoint::completed_with_bytes(
        0,
        "stage0",
        "out",
        0,
        LaneElemKind::F32,
        &bytes,
        true,
        1,
    )
    .unwrap();
    DeviceReplayRecord {
        graph_name: "adv_odd_tile".into(),
        graph_sha256: sha256_hex(b"graph_v1"),
        build_id: "build-0.1.0".into(),
        backend,
        precision: ReplayPrecision {
            mode: PrecisionMode::ExactPortable,
            max_ulps: 0,
            math_mode: "safe".into(),
            shader_sha256: shader_sha.clone(),
            fma_contract: false,
            ftz_risk: false,
            proof_sha256: None,
        },
        shape,
        plan: ExecutionPlan {
            stages: vec![PlanStage {
                index: 0,
                name: "stage0".into(),
                entry_name: "main_cs".into(),
                shader_sha256: shader_sha,
                workgroup_size: [8, 1, 1],
                buffer_bindings: vec!["in".into(), "out".into()],
            }],
            resident_buffers: vec![PlannedBuffer {
                label: "out".into(),
                byte_size: bytes.len() as u64,
                resident_only: true,
            }],
            normal_readback_bytes: 0,
            normal_sync_points: 0,
        },
        inputs: vec![RecordedInput::inline("in", &f32_bytes(&[1.0, 2.0])).unwrap()],
        fence_outcomes: vec![FenceOutcomeRecord {
            submission_id: 1,
            queue_id: 0,
            epoch: 1,
            fence_value: 1,
            outcome: FenceOutcome::Completed,
            gpu_ns,
            sync_barrier_inserted: true,
            detail: "ok".into(),
        }],
        checkpoints: vec![cp],
        capture_overhead: CaptureOverhead {
            capture_enabled: true,
            normal_readback_bytes: 0,
            normal_sync_points: 0,
            capture_readback_bytes: bytes.len() as u64,
            capture_staging_bytes: bytes.len() as u64,
            capture_sync_barriers: 1,
            extra_readback_bytes: bytes.len() as u64,
            extra_staging_bytes: bytes.len() as u64,
            extra_sync_barriers: 1,
            restored_readback_bytes: Some(0),
            restored_sync_points: Some(0),
            no_readback_restored: true,
        },
    }
}

#[test]
fn t05_adv_envelope_rejects_tamper_duplicate_and_extra_unauthenticated_keys() {
    let lanes: Vec<f32> = (0..19).map(|i| i as f32).collect();
    let rec = sample_record(ReplayBackend::from_device_info(&real_metal_info()), Some(1234), &lanes);
    let encoded = rec.encode_json().expect("control encode");
    assert_eq!(DeviceReplayRecord::decode_json(&encoded).unwrap(), rec);

    // Tampered payload_sha256.
    let bad_sha = encoded.replacen(
        "\"payload_sha256\":\"",
        "\"payload_sha256\":\"0",
        1,
    );
    assert!(
        DeviceReplayRecord::decode_json(&bad_sha).is_err(),
        "tampered payload_sha256 must be rejected"
    );

    // Duplicate key in envelope.
    let dup_env = format!("{{\"magic\":\"SLMDEVR1\",{}", &encoded[1..]);
    assert!(
        DeviceReplayRecord::decode_json(&dup_env).is_err(),
        "duplicate envelope key must be rejected"
    );

    // Unauthenticated extra key injected into outer envelope (payload_sha256 still matches!).
    let extra_env = format!(
        "{{\"extra_note\":\"/Users/alice/secret\",{}",
        &encoded[1..]
    );
    assert!(
        DeviceReplayRecord::decode_json(&extra_env).is_err(),
        "unauthenticated extra key in envelope must be rejected fail-closed"
    );

    // Unauthenticated extra key injected inside record object (canonical payload_sha256 still matches!).
    let extra_rec = encoded.replacen(
        "\"record\":{",
        "\"record\":{\"spoofed_field\":\"tampered\",",
        1,
    );
    assert!(
        DeviceReplayRecord::decode_json(&extra_rec).is_err(),
        "unauthenticated extra key inside record must be rejected fail-closed"
    );
}

#[test]
fn t05_adv_rejects_host_path_in_every_string_field() {
    let lanes: Vec<f32> = (0..19).map(|i| i as f32).collect();
    let base = sample_record(ReplayBackend::from_device_info(&real_metal_info()), Some(1234), &lanes);
    let leak = "err at /Users/alice/secret.slime:42";

    // Control: graph_name rejects host path.
    let mut r = base.clone();
    r.graph_name = leak.into();
    assert!(r.validate_structural().is_err(), "control graph_name leak");

    let mut cases: Vec<(&str, DeviceReplayRecord)> = Vec::new();
    let mut c = base.clone();
    c.fence_outcomes[0].detail = leak.into();
    cases.push(("fence_outcomes[0].detail", c));

    let mut c = base.clone();
    c.backend.device_name = leak.into();
    cases.push(("backend.device_name", c));

    let mut c = base.clone();
    c.backend.driver_version = leak.into();
    cases.push(("backend.driver_version", c));

    let mut c = base.clone();
    c.precision.math_mode = leak.into();
    cases.push(("precision.math_mode", c));

    let mut c = base.clone();
    c.plan.stages[0].entry_name = leak.into();
    cases.push(("plan.stages[0].entry_name", c));

    let mut c = base.clone();
    c.plan.stages[0].buffer_bindings[0] = leak.into();
    cases.push(("plan.stages[0].buffer_bindings[0]", c));

    let mut c = base.clone();
    c.plan.resident_buffers[0].label = leak.into();
    cases.push(("plan.resident_buffers[0].label", c));

    let mut leaked_fields = Vec::new();
    for (name, rec) in cases {
        if rec.validate_structural().is_ok() {
            leaked_fields.push(name);
        }
    }
    assert!(
        leaked_fields.is_empty(),
        "host path leaked through validate_structural() in fields: {leaked_fields:?}"
    );
}

#[test]
fn t05_adv_honesty_guard_and_missing_gpu_timing() {
    let lanes: Vec<f32> = (0..19).map(|i| i as f32).collect();
    let real = ReplayBackend::from_device_info(&real_metal_info());

    // Control: real GPU pair with hardware gpu_ns certifies DeviceTiming.
    let exp_ok = sample_record(real.clone(), Some(5000), &lanes);
    let rep_ok = verify_device_replay(
        &exp_ok,
        &exp_ok,
        ReplayMode::ExactDeviceReplay,
        CertificationTarget::DeviceTiming,
    )
    .unwrap();
    assert_eq!(rep_ok.verdict, ReplayVerdict::Passed);
    assert!(rep_ok.certifies_device_timing);

    // Forged CpuOracle claiming DiscreteGpu must still be Inconclusive.
    let mut forged_cpu = real.clone();
    forged_cpu.kind = GpuBackendKind::CpuOracle;
    forged_cpu.device_class = GpuDeviceClass::DiscreteGpu;
    let cpu_rec = sample_record(forged_cpu, Some(5000), &lanes);
    for target in [CertificationTarget::DeviceTiming, CertificationTarget::DriverFault] {
        let rep = verify_device_replay(&exp_ok, &cpu_rec, ReplayMode::ExactDeviceReplay, target).unwrap();
        assert_eq!(rep.verdict, ReplayVerdict::Inconclusive);
        assert!(!rep.certifies_device_timing);
        assert!(!rep.certifies_driver_fault);
    }

    // VirtualGpu on Metal must still be Inconclusive.
    let mut virt = real.clone();
    virt.device_class = GpuDeviceClass::VirtualGpu;
    let virt_rec = sample_record(virt, Some(5000), &lanes);
    for target in [CertificationTarget::DeviceTiming, CertificationTarget::DriverFault] {
        let rep = verify_device_replay(&virt_rec, &virt_rec, ReplayMode::ExactDeviceReplay, target).unwrap();
        assert_eq!(rep.verdict, ReplayVerdict::Inconclusive);
        assert!(!rep.certifies_device_timing);
        assert!(!rep.certifies_driver_fault);
    }

    // Real GPU pair with non-exact mode must be Inconclusive for timing/driver faults.
    for mode in [
        ReplayMode::ScalarSemantic,
        ReplayMode::ToleranceBased {
            max_ulps: 1,
            max_abs_err: 1e-6,
        },
    ] {
        for target in [CertificationTarget::DeviceTiming, CertificationTarget::DriverFault] {
            let rep = verify_device_replay(&exp_ok, &exp_ok, mode, target).unwrap();
            assert_eq!(rep.verdict, ReplayVerdict::Inconclusive);
            assert!(!rep.certifies_device_timing);
            assert!(!rep.certifies_driver_fault);
        }
    }

    // Real GPU pair asking to certify DeviceTiming when NO gpu_ns timestamps exist MUST NOT return Passed.
    let no_ts = sample_record(real, None, &lanes);
    let rep_no_ts = verify_device_replay(
        &no_ts,
        &no_ts,
        ReplayMode::ExactDeviceReplay,
        CertificationTarget::DeviceTiming,
    )
    .unwrap();
    assert!(!rep_no_ts.certifies_device_timing);
    assert_eq!(
        rep_no_ts.verdict,
        ReplayVerdict::Inconclusive,
        "DeviceTiming with zero gpu_ns timestamps must return Inconclusive, got {:?}",
        rep_no_ts.verdict
    );
}

#[test]
fn t05_adv_ulp_edges_and_nan_tolerance_fail_closed() {
    assert_eq!(ulp_distance_f32(-0.0, 0.0), Some(0));
    assert_eq!(ulp_distance_f32(f32::from_bits(1), 0.0), Some(1));
    assert_eq!(ulp_distance_f32(-f32::from_bits(1), f32::from_bits(1)), Some(2));
    assert_eq!(ulp_distance_f32(f32::INFINITY, f32::INFINITY), Some(0));
    assert_eq!(ulp_distance_f32(f32::INFINITY, f32::NEG_INFINITY), None);
    assert_eq!(ulp_distance_f32(f32::INFINITY, f32::MAX), None);
    assert_eq!(ulp_distance_f32(f32::NAN, 1.0), None);
    assert_eq!(ulp_distance_f32(f32::NAN, f32::NAN), None);

    // ToleranceBased with NaN max_abs_err must fail closed, never silently pass a divergent lane.
    let real = ReplayBackend::from_device_info(&real_metal_info());
    let exp_lanes = [1.0f32, 2.0, 3.0, 4.0];
    let act_lanes = [1.0f32, 2.0, f32::from_bits(3.0f32.to_bits() + 1), 4.0];
    let exp = sample_record(real.clone(), Some(100), &exp_lanes);
    let act = sample_record(real, Some(100), &act_lanes);
    let rep = verify_device_replay(
        &exp,
        &act,
        ReplayMode::ToleranceBased {
            max_ulps: 4,
            max_abs_err: f64::NAN,
        },
        CertificationTarget::LaneValues,
    );
    assert!(
        !matches!(rep, Ok(ref r) if r.verdict == ReplayVerdict::Passed),
        "ToleranceBased with max_abs_err = NaN must fail closed (Err or non-Passed), got {rep:?}"
    );
}

#[test]
fn t05_adv_slice_first_divergence_odd_tile_and_truncated_length() {
    let real = ReplayBackend::from_device_info(&real_metal_info());
    let exp_lanes: Vec<f32> = (0..19).map(|i| i as f32).collect();
    let mut exp = sample_record(real.clone(), Some(100), &exp_lanes);
    // Add stage 1 checkpoint; stage 0 should still win if both diverge.
    exp.checkpoints.push(
        DiagnosticCheckpoint::completed_with_bytes(
            1,
            "stage1",
            "out",
            0,
            LaneElemKind::F32,
            &f32_bytes(&exp_lanes),
            true,
            2,
        )
        .unwrap(),
    );

    // Both stage 0 (lane 18, odd tail) and stage 1 (lane 0) diverge -> stage 0 lane 18 wins.
    let mut act_s0 = exp.clone();
    let mut bad0 = exp_lanes.clone();
    bad0[18] = 999.0;
    let mut bad1 = exp_lanes.clone();
    bad1[0] = -1.0;
    act_s0.checkpoints[0] = DiagnosticCheckpoint::completed_with_bytes(
        0,
        "stage0",
        "out",
        0,
        LaneElemKind::F32,
        &f32_bytes(&bad0),
        true,
        1,
    )
    .unwrap();
    act_s0.checkpoints[1] = DiagnosticCheckpoint::completed_with_bytes(
        1,
        "stage1",
        "out",
        0,
        LaneElemKind::F32,
        &f32_bytes(&bad1),
        true,
        2,
    )
    .unwrap();
    let d0 = slice_first_divergence(&exp, &act_s0).unwrap().unwrap();
    assert_eq!(d0.stage_index, 0);
    assert_eq!(d0.global_lane, 18);
    assert_eq!(d0.tile_index, 2);
    assert_eq!(d0.lane_in_tile, 2);
    assert!(d0.is_odd_tile_tail);
    assert_eq!(d0.repro_window_lanes, [16, 19]);

    // Stage 0 matches, stage 1 diverges at boundary lane 15 (end of full tile 1).
    let mut act_15 = exp.clone();
    let mut bad15 = exp_lanes.clone();
    bad15[15] = 123.0;
    act_15.checkpoints[1] = DiagnosticCheckpoint::completed_with_bytes(
        1,
        "stage1",
        "out",
        0,
        LaneElemKind::F32,
        &f32_bytes(&bad15),
        true,
        2,
    )
    .unwrap();
    let d15 = slice_first_divergence(&exp, &act_15).unwrap().unwrap();
    assert_eq!(d15.stage_index, 1);
    assert_eq!(d15.global_lane, 15);
    assert_eq!(d15.tile_index, 1);
    assert_eq!(d15.lane_in_tile, 7);
    assert!(!d15.is_odd_tile_tail);
    assert_eq!(d15.repro_window_lanes, [8, 16]);

    // Truncated checkpoint: expected 19 lanes, actual 16 identical lanes -> lane 16 IS in the odd tile tail!
    let mut act_trunc = exp.clone();
    act_trunc.checkpoints[0] = DiagnosticCheckpoint::completed_with_bytes(
        0,
        "stage0",
        "out",
        0,
        LaneElemKind::F32,
        &f32_bytes(&exp_lanes[..16]),
        true,
        1,
    )
    .unwrap();
    let dt = slice_first_divergence(&exp, &act_trunc).unwrap().unwrap();
    assert_eq!(dt.global_lane, 16);
    assert_eq!(dt.tile_index, 2);
    assert_eq!(dt.lane_in_tile, 0);
    assert!(
        dt.is_odd_tile_tail,
        "truncating at lane 16 of 19 (workgroup 8) must mark is_odd_tile_tail = true"
    );
}

struct AsyncCancelMockDriver {
    info: GpuDeviceInfo,
    buffers: BTreeMap<u32, Vec<u8>>,
    next_fence: u64,
    ready_fences: BTreeMap<u64, bool>,
}

impl AsyncCancelMockDriver {
    fn new() -> Self {
        Self {
            info: real_metal_info(),
            buffers: BTreeMap::new(),
            next_fence: 1,
            ready_fences: BTreeMap::new(),
        }
    }
}

impl GpuBackendDriver for AsyncCancelMockDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }
    fn alloc_buffer(&mut self, id: u32, desc: &BufferDesc) -> Result<(), GpuError> {
        self.buffers.insert(id, vec![0xAA; desc.byte_size as usize]);
        Ok(())
    }
    fn release_buffer(&mut self, id: u32) -> Result<(), GpuError> {
        self.buffers.remove(&id);
        Ok(())
    }
    fn write_buffer(&mut self, id: u32, off: u64, data: &[u8]) -> Result<(), GpuError> {
        let buf = self.buffers.get_mut(&id).unwrap();
        buf[off as usize..off as usize + data.len()].copy_from_slice(data);
        Ok(())
    }
    fn read_buffer(&mut self, id: u32, off: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        let buf = self.buffers.get(&id).unwrap();
        Ok(buf[off as usize..off as usize + len as usize].to_vec())
    }
    fn compile_pipeline(
        &mut self,
        id: u32,
        entry_name: &str,
        workgroup_size: [u32; 3],
        _shader_bytes: &[u8],
    ) -> Result<CompiledPipelineInfo, GpuError> {
        Ok(CompiledPipelineInfo {
            pipeline_id: id,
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
        async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        let f = self.next_fence;
        self.next_fence += 1;
        self.ready_fences.insert(f, !async_mode);
        Ok((f, (!async_mode).then_some(777)))
    }
    fn poll_fence(&mut self, fence: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        if self.ready_fences.get(&fence).copied().unwrap_or(false) {
            Ok(AsyncPollStatus::Ready(Some(777)))
        } else {
            Ok(AsyncPollStatus::Pending)
        }
    }
    fn wait_fence(&mut self, fence: u64) -> Result<Option<u64>, GpuError> {
        self.ready_fences.insert(fence, true);
        Ok(Some(777))
    }
    fn recover_device(&mut self) -> Result<(), GpuError> {
        Ok(())
    }
}

#[test]
fn t05_adv_cancel_submission_abandons_direct_and_dependent_readbacks() {
    let mut session =
        GpuExecutionSession::new(AsyncCancelMockDriver::new(), 1024 * 1024, FeatureRequest::default())
            .unwrap();
    let pipe = session.compile_pipeline("main", [8, 1, 1], b"noop").unwrap();
    let b1 = session
        .create_buffer(BufferDesc {
            label: "b1".into(),
            byte_size: 16,
            usage: BufferUsage::STORAGE
                .union(BufferUsage::MAP_READ)
                .union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::DeviceLocal,
        })
        .unwrap();
    let b2 = session
        .create_buffer(BufferDesc {
            label: "b2".into(),
            byte_size: 16,
            usage: BufferUsage::STORAGE
                .union(BufferUsage::MAP_READ)
                .union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::DeviceLocal,
        })
        .unwrap();
    let b3 = session
        .create_buffer(BufferDesc {
            label: "b3".into(),
            byte_size: 16,
            usage: BufferUsage::STORAGE
                .union(BufferUsage::MAP_READ)
                .union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::DeviceLocal,
        })
        .unwrap();
    let payload = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    session.write_buffer(b3, 0, &payload).unwrap();

    let q = QueueId(0);
    let s1 = session
        .dispatch(
            q,
            pipe,
            DispatchMode::Direct([1, 1, 1]),
            &[SubmissionBinding {
                buffer: b1,
                span: SubresourceSpan::Bytes(ByteSpan::whole(16)),
                group: 0,
                binding: 0,
                access: GpuAccessMode::ReadWrite,
            }],
            &[],
            true,
            true,
        )
        .unwrap();
    let s2 = session
        .dispatch(
            q,
            pipe,
            DispatchMode::Direct([1, 1, 1]),
            &[
                SubmissionBinding {
                    buffer: b1,
                    span: SubresourceSpan::Bytes(ByteSpan::whole(16)),
                    group: 0,
                    binding: 0,
                    access: GpuAccessMode::Read,
                },
                SubmissionBinding {
                    buffer: b2,
                    span: SubresourceSpan::Bytes(ByteSpan::whole(16)),
                    group: 0,
                    binding: 1,
                    access: GpuAccessMode::ReadWrite,
                },
            ],
            &[s1.fence],
            true,
            true,
        )
        .unwrap();
    let t1 = session
        .begin_async_readback(s1, b1, ByteSpan::whole(16))
        .unwrap();
    let t2 = session
        .begin_async_readback(s2, b2, ByteSpan::whole(16))
        .unwrap();

    session.cancel_submission(s1).unwrap();
    assert_eq!(
        session.poll_readback(t1).unwrap_err().kind,
        GpuErrorKind::AbandonedGeneration
    );
    assert_eq!(
        session.wait_readback(t2).unwrap_err().kind,
        GpuErrorKind::AbandonedGeneration
    );
    assert_eq!(session.transfer_stats().bytes_readback, 0);

    // Control: independent submission completes and returns exact payload.
    let s3 = session
        .dispatch(
            q,
            pipe,
            DispatchMode::Direct([1, 1, 1]),
            &[SubmissionBinding {
                buffer: b3,
                span: SubresourceSpan::Bytes(ByteSpan::whole(16)),
                group: 0,
                binding: 0,
                access: GpuAccessMode::Read,
            }],
            &[],
            true,
            true,
        )
        .unwrap();
    let t3 = session
        .begin_async_readback(s3, b3, ByteSpan::whole(16))
        .unwrap();
    assert_eq!(session.wait_readback(t3).unwrap(), payload);
}
