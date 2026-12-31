//! Exact-by-default GPU floating-point arithmetic, `@within(ulps)` tolerance typing,
//! startup self-testing, proof-gated chip-native fast paths, and replay provenance.
//!
//! Every `f32` operation defaults to a correctly-rounded (0 ULP, round-to-nearest-even,
//! canonical quiet NaN `0x7fc0_0000`, signed zeros and subnormals preserved) pure-32-bit
//! portable helper valid across WGSL 1.0, SPIR-V 1.3, MSL 2.1, and HLSL SM 5.1/6.0.
//! Plain chip operations are enabled ONLY when both the deterministic startup self-test
//! passes AND a matching [`ChipProofCertificate`] certifies that exact chip/driver/op.

pub(crate) mod naga_import;
pub mod oracle;
pub mod precision;
pub mod startup_test;
pub mod type_check;

pub use oracle::{
    add_f32_bits, canon_nan_bits, div_f32_bits, eq_exact_ignoring_nan_payload, eq_f32_bits,
    fma_f32_bits, is_inf_bits, is_nan_bits, is_subnormal_bits, is_zero_bits, lt_f32_bits,
    mul_f32_bits, sqrt_f32_bits, sub_f32_bits, ulp_diff_f32_bits, CANON_NAN_F32_BITS,
};
pub use precision::{
    device_fingerprint, ChipExactnessProfile, ChipProofCertificate, ExactnessOp,
    FloatPrecision, OpStrategy, ProofScope,
};
pub use startup_test::{
    build_startup_probe_module, build_startup_probes, evaluate_startup_probe, oracle_basic,
    probe_corpus_sha256, run_live_startup_probe, GpuMathModeProvenance, LiveStartupProbeResult,
    OpStartupResult, ProbeTriple, SoftwareGpuModel, StartupTestReport,
};
pub use type_check::{validate_precision_flow, PrecisionAnnotations};

/// Returns the embedded pure-`u32`/`f32` WGSL source for exact basic binary32 operations.
pub fn basic_exact_wgsl() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| crate::wgsl_embeds::gunzip_str(crate::wgsl_embeds::BASIC_EXACT_WGSL_GZ))
}

/// Returns the embedded pure-`u32` `vec2<u32>` binary64 + zero-table exact transcendental WGSL source.
pub fn transcendentals_exact_wgsl() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| {
        crate::wgsl_embeds::gunzip_str(crate::wgsl_embeds::TRANSCENDENTALS_EXACT_WGSL_GZ)
    })
}
