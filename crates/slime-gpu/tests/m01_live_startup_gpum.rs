//! Live hardware startup exactness probe and `.slimerun` `GPUM` provenance tests (M01).

#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use slime_gpu::backend::{AsyncPollStatus, CompiledPipelineInfo, DispatchMode, GpuBackendDriver};
use slime_gpu::capabilities::{
    GpuBackendKind, GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuFeatureFlags,
};
use slime_gpu::error::{GpuError, GpuErrorKind};
use slime_gpu::exact::{run_live_startup_probe, ExactnessOp};
use slime_gpu::native_rt::NativeGpuDriver;
use slime_gpu::resources::{BufferDesc, QueueId};
use slime_gpu::CompileOptions;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn ensure_metal_runtime() -> PathBuf {
    static INIT: OnceLock<PathBuf> = OnceLock::new();
    INIT.get_or_init(|| {
        let root = repo_root();
        let rt = root.join("target/slime-rt-gpu/slime_gpu_metal");
        if !rt.exists() {
            let status = Command::new("bash")
                .arg(root.join("runtime/slime-rt-gpu/build.sh"))
                .status()
                .expect("build metal runtime");
            assert!(status.success(), "runtime/slime-rt-gpu/build.sh failed");
        }
        rt
    })
    .clone()
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[test]
fn live_metal_exact_startup_probe_passes_zero_diffs_and_emits_gpum_provenance() {
    let rt = ensure_metal_runtime();
    let mut driver = NativeGpuDriver::spawn(&rt).expect("spawn slime_gpu_metal");
    let res = run_live_startup_probe(&mut driver, &CompileOptions::default())
        .expect("exact live startup probe");

    assert!(
        res.report.all_full_domain_passed(),
        "exact portable mode must pass all 7 basic ops bit-for-bit on Metal: {:?}",
        res.report.results
    );
    assert_eq!(res.report.results.len(), 7);
    assert_eq!(res.provenance.kernel_name, "m01_startup_probe");
    assert_eq!(res.provenance.backend, "metal");
    assert_eq!(res.provenance.mode, "exact");
    assert_eq!(res.provenance.max_ulps, 0);
    assert!(res.provenance.proof_sha256.is_none());
    assert!(is_sha256_hex(&res.provenance.device_fingerprint));
    assert!(is_sha256_hex(&res.provenance.shader_sha256));
    assert_eq!(res.provenance.device_fingerprint, res.report.device_fingerprint);
    let json = res.provenance.to_json();
    assert!(json.contains("\"mode\":\"exact\""), "{json}");
    assert!(json.contains("\"max_ulps\":0"), "{json}");
    assert!(json.contains("\"proof_sha256\":null"), "{json}");
}

#[test]
fn live_metal_within_four_startup_probe_catches_real_hardware_fma_ftz() {
    let rt = ensure_metal_runtime();
    let mut driver = NativeGpuDriver::spawn(&rt).expect("spawn slime_gpu_metal");
    let res = run_live_startup_probe(
        &mut driver,
        &CompileOptions::default().with_within_ulps(4),
    )
    .expect("within_ulps(4) live startup probe");

    assert_eq!(res.provenance.backend, "metal");
    assert_eq!(res.provenance.mode, "within_4_ulps");
    assert_eq!(res.provenance.max_ulps, 4);
    assert!(res.provenance.proof_sha256.is_none());
    assert!(is_sha256_hex(&res.provenance.shader_sha256));
    let fma = res
        .report
        .result_for(ExactnessOp::Fma)
        .expect("FMA startup result");
    assert!(
        !fma.normal_scope_passed(),
        "raw metal::fma must fail normal-scope pre-rounding FTZ traps on Apple Silicon: {fma:?}"
    );
}

struct UnsupportedDriver {
    info: GpuDeviceInfo,
}

impl GpuBackendDriver for UnsupportedDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }
    fn alloc_buffer(&mut self, _: u32, _: &BufferDesc) -> Result<(), GpuError> {
        panic!("must not allocate buffers on unsupported backend")
    }
    fn release_buffer(&mut self, _: u32) -> Result<(), GpuError> {
        Ok(())
    }
    fn write_buffer(&mut self, _: u32, _: u64, _: &[u8]) -> Result<(), GpuError> {
        panic!("must not write buffers on unsupported backend")
    }
    fn read_buffer(&mut self, _: u32, _: u64, _: u64) -> Result<Vec<u8>, GpuError> {
        panic!("must not read buffers on unsupported backend")
    }
    fn compile_pipeline(
        &mut self,
        _: u32,
        _: &str,
        _: [u32; 3],
        _: &[u8],
    ) -> Result<CompiledPipelineInfo, GpuError> {
        panic!("must not compile pipeline on unsupported backend")
    }
    fn submit_dispatch(
        &mut self,
        _: QueueId,
        _: u32,
        _: DispatchMode,
        _: &[(u32, u64)],
        _: &[u64],
        _: bool,
        _: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        panic!("must not dispatch on unsupported backend")
    }
    fn poll_fence(&mut self, _: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        panic!("must not poll on unsupported backend")
    }
    fn wait_fence(&mut self, _: u64) -> Result<Option<u64>, GpuError> {
        panic!("must not wait on unsupported backend")
    }
    fn recover_device(&mut self) -> Result<(), GpuError> {
        Ok(())
    }
}

#[test]
fn live_startup_probe_refuses_unsupported_backend_without_cpu_fallback() {
    let mut driver = UnsupportedDriver {
        info: GpuDeviceInfo {
            backend: GpuBackendKind::WebGpu,
            device_name: "stub".into(),
            vendor: "test".into(),
            vendor_id: 0,
            device_id: 0,
            architecture: "none".into(),
            driver_version: "0".into(),
            device_class: GpuDeviceClass::Unknown,
            limits: GpuDeviceLimits::default(),
            features: GpuFeatureFlags::NONE,
        },
    };
    let err = run_live_startup_probe(&mut driver, &CompileOptions::default())
        .expect_err("WebGpu stub must be refused without CPU fallback");
    assert_eq!(err.kind, GpuErrorKind::Unsupported);
}

#[test]
fn live_metal_reused_driver_runs_distinct_exact_and_within_ulps_pipelines() {
    let rt = ensure_metal_runtime();
    let mut driver = NativeGpuDriver::spawn(&rt).expect("spawn shared slime_gpu_metal");

    let exact = run_live_startup_probe(&mut driver, &CompileOptions::default())
        .expect("first exact probe");
    assert!(exact.report.all_full_domain_passed(), "{:?}", exact.report.results);
    assert_eq!(exact.provenance.mode, "exact");

    let fast = run_live_startup_probe(
        &mut driver,
        &CompileOptions::default().with_within_ulps(4),
    )
    .expect("second within_4_ulps probe on same driver");
    assert_eq!(fast.provenance.mode, "within_4_ulps");
    assert_ne!(fast.provenance.shader_sha256, exact.provenance.shader_sha256);
    let fma = fast.report.result_for(ExactnessOp::Fma).expect("FMA result");
    assert!(
        !fma.normal_scope_passed(),
        "reused driver must execute the second raw shader, not the cached exact one: {fma:?}"
    );
}

#[test]
fn math_mode_summary_and_json_escape_handle_mixed_guarded_and_quotes() {
    use slime_gpu::exact::{
        ChipExactnessProfile, FloatPrecision, GpuMathModeProvenance, OpStrategy,
    };

    let mut prof = ChipExactnessProfile::portable_exact();
    prof.strategies = vec![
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
                proof_sha256: "a".repeat(64),
            },
        ),
    ];
    let (mode, max_ulps, proof) = prof.math_mode_summary();
    assert_eq!(mode, "exact_chip_native", "mixed profile must not over-claim all ops guarded");
    assert_eq!(max_ulps, 0);
    assert_eq!(proof, Some("a".repeat(64)));

    prof.strategies[1].1 = OpStrategy::ChipNative {
        subnormal_guarded: true,
        proof_sha256: "a".repeat(64),
    };
    assert_eq!(prof.math_mode_summary().0, "exact_chip_native_guarded");
    assert_eq!(FloatPrecision::Exact.max_ulps(), 0);

    let prov = GpuMathModeProvenance {
        kernel_name: "k\"a\\b".into(),
        backend: "metal".into(),
        mode: "exact".into(),
        max_ulps: 0,
        device_fingerprint: "1".repeat(64),
        shader_sha256: "2".repeat(64),
        proof_sha256: None,
    };
    assert!(prov.to_json().contains("\"kernel\":\"k\\\"a\\\\b\""), "{}", prov.to_json());
}
