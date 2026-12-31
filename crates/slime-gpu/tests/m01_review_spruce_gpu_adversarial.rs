//! Independent blind adversarial tests for M01 live GPU startup probe (`slime-gpu`).

use std::path::PathBuf;

use slime_gpu::exact::{
    run_live_startup_probe, ChipExactnessProfile, ExactnessOp, FloatPrecision,
    GpuMathModeProvenance, OpStrategy,
};
use slime_gpu::{
    AsyncPollStatus, BufferDesc, CompiledPipelineInfo, DispatchMode, GpuBackendDriver,
    GpuBackendKind, GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuError, GpuErrorKind,
    GpuFeatureFlags, NativeGpuDriver, QueueId,
};

struct StubDriver {
    info: GpuDeviceInfo,
    allocated: Vec<u32>,
    released: Vec<u32>,
    fail_compile: bool,
}

impl StubDriver {
    fn new(backend: GpuBackendKind, fail_compile: bool) -> Self {
        Self {
            info: GpuDeviceInfo {
                backend,
                device_name: "stub".into(),
                vendor: "stub".into(),
                vendor_id: 0,
                device_id: 0,
                architecture: "stub".into(),
                driver_version: "1.0".into(),
                device_class: GpuDeviceClass::SoftwareCpu,
                limits: GpuDeviceLimits::default(),
                features: GpuFeatureFlags::default(),
            },
            allocated: Vec::new(),
            released: Vec::new(),
            fail_compile,
        }
    }
}

impl GpuBackendDriver for StubDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }
    fn alloc_buffer(&mut self, id: u32, _desc: &BufferDesc) -> Result<(), GpuError> {
        self.allocated.push(id);
        Ok(())
    }
    fn write_buffer(&mut self, _id: u32, _offset: u64, _bytes: &[u8]) -> Result<(), GpuError> {
        Ok(())
    }
    fn read_buffer(&mut self, _id: u32, _offset: u64, _byte_len: u64) -> Result<Vec<u8>, GpuError> {
        Ok(Vec::new())
    }
    fn release_buffer(&mut self, id: u32) -> Result<(), GpuError> {
        self.released.push(id);
        Ok(())
    }
    fn compile_pipeline(
        &mut self,
        id: u32,
        entry: &str,
        wg: [u32; 3],
        _shader: &[u8],
    ) -> Result<CompiledPipelineInfo, GpuError> {
        if self.fail_compile {
            Err(GpuError::new(
                GpuErrorKind::ShaderInvalid,
                "injected compile failure",
            ))
        } else {
            Ok(CompiledPipelineInfo {
                pipeline_id: id,
                entry_name: entry.into(),
                workgroup_size: wg,
            })
        }
    }
    fn submit_dispatch(
        &mut self,
        _q: QueueId,
        _pipe: u32,
        _mode: DispatchMode,
        _bindings: &[(u32, u64)],
        _barriers: &[u64],
        _wait: bool,
        _time: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        Ok((1, None))
    }
    fn poll_fence(&mut self, _fence: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        Ok(AsyncPollStatus::Ready(None))
    }
    fn wait_fence(&mut self, _fence: u64) -> Result<Option<u64>, GpuError> {
        Ok(None)
    }
    fn recover_device(&mut self) -> Result<(), GpuError> {
        Ok(())
    }
}

fn metal_path() -> PathBuf {
    if let Some(p) = std::env::var_os("SLIME_GPU_METAL") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let td = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    for sub in ["rt-gpu/slime_gpu_metal", "slime-rt-gpu/slime_gpu_metal"] {
        let p = td.join(sub);
        if p.is_file() {
            return p;
        }
    }
    panic!("slime_gpu_metal runtime binary not found under {}", td.display());
}

#[test]
fn m01_probe_refuses_unsupported_and_cleans_up_on_compile_failure() {
    let mut web = StubDriver::new(GpuBackendKind::WebGpu, false);
    let err = run_live_startup_probe(&mut web, &slime_gpu::CompileOptions::default())
        .expect_err("WebGpu stub must be rejected");
    assert_eq!(err.kind, GpuErrorKind::Unsupported);
    assert!(web.allocated.is_empty());

    let mut metal_fail = StubDriver::new(GpuBackendKind::Metal, true);
    let cerr = run_live_startup_probe(&mut metal_fail, &slime_gpu::CompileOptions::default())
        .expect_err("injected compile failure must propagate");
    assert_eq!(cerr.kind, GpuErrorKind::ShaderInvalid);
    assert!(!metal_fail.allocated.is_empty());
    assert_eq!(metal_fail.allocated, metal_fail.released, "buffers leaked on error");
}

#[test]
fn m01_live_metal_startup_probe_exact_and_within_ulps() {
    let mut drv = NativeGpuDriver::spawn(&metal_path()).expect("spawn Metal driver");
    let exact = run_live_startup_probe(&mut drv, &slime_gpu::CompileOptions::default())
        .expect("exact startup probe");
    assert_eq!(exact.provenance.kernel_name, "m01_startup_probe");
    assert_eq!(exact.provenance.backend, "metal");
    assert_eq!(exact.provenance.mode, "exact");
    assert_eq!(exact.provenance.max_ulps, 0);
    assert_eq!(exact.provenance.shader_sha256.len(), 64);
    assert!(!exact.provenance.device_fingerprint.is_empty());
    assert!(exact.provenance.proof_sha256.is_none());
    for r in &exact.report.results {
        assert_eq!(r.diff_count, 0, "exact portable op {:?} had diffs: {r:?}", r.op);
    }

    let relaxed = run_live_startup_probe(
        &mut drv,
        &slime_gpu::CompileOptions::default().with_within_ulps(4),
    )
    .expect("within_4_ulps startup probe");
    assert_eq!(relaxed.provenance.mode, "within_4_ulps");
    assert_eq!(relaxed.provenance.max_ulps, 4);
    assert!(relaxed.provenance.proof_sha256.is_none());
    let fma_res = relaxed
        .report
        .results
        .iter()
        .find(|r| r.op == ExactnessOp::Fma)
        .expect("fma result");
    assert!(fma_res.diff_count > 0, "expected fast-math/native metal::fma probe to surface real diff");
}

#[test]
fn m01_math_mode_summary_mixed_guarded_and_json_escape() {
    // Mixed guarded + unguarded chip-native strategies must NOT over-claim "exact_chip_native_guarded".
    let mut p = ChipExactnessProfile::portable_exact();
    p.precision = FloatPrecision::Exact;
    p.strategies = vec![
        (
            ExactnessOp::Add,
            OpStrategy::ChipNative {
                subnormal_guarded: true,
                proof_sha256: "a".repeat(64),
            },
        ),
        (
            ExactnessOp::Mul,
            OpStrategy::ChipNative {
                subnormal_guarded: false,
                proof_sha256: "b".repeat(64),
            },
        ),
    ];
    let (label, ulps, proof) = p.math_mode_summary();
    assert_eq!(ulps, 0);
    assert!(proof.is_some());
    assert_eq!(
        label, "exact_chip_native",
        "mixed guarded+unguarded profile falsely claimed `{label}`"
    );

    // GpuMathModeProvenance::to_json must emit valid JSON even if strings contain quotes/backslashes.
    let prov = GpuMathModeProvenance {
        kernel_name: "k\"test\\1".into(),
        backend: "metal".into(),
        mode: "exact".into(),
        max_ulps: 0,
        device_fingerprint: "fp".into(),
        shader_sha256: "0".repeat(64),
        proof_sha256: None,
    };
    let j = prov.to_json();
    assert!(
        !j.contains(r#""k"test\1""#),
        "to_json did not escape quotes/backslashes: {j}"
    );
}
