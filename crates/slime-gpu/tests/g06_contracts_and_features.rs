#![allow(clippy::unwrap_used)]

//! Backend-independent G06 contract tests:
//! - Feature negotiation, portable fallbacks, and explicit `E_GPU_UNSUPPORTED`
//! - Reflection validation, SHA-256 hash determinism, and tamper rejection
//! - Static compute data-race proofs (`E_GPU_DATA_RACE`) including negative cases
//! - Explicit non-macOS/missing-SDK runtime refusal (`slime_gpu_vulkan`, `slime_gpu_d3d12`)

use std::path::Path;

use slime_gpu::capabilities::{
    resolve_feature_plan, FeatureFallback, FeatureRequest, GpuBackendKind, GpuDeviceClass,
    GpuDeviceInfo, GpuDeviceLimits, GpuFeatureFlags,
};
use slime_gpu::error::GpuErrorKind;
use slime_gpu::hash::sha256_hex;
use slime_gpu::native_rt::NativeGpuDriver;
use slime_gpu::reflection::{validate_bundle_reflection, validate_ptx_text, validate_spirv_words};
use slime_gpu::*;

fn minimal_device(features: GpuFeatureFlags) -> GpuDeviceInfo {
    GpuDeviceInfo {
        backend: GpuBackendKind::WebGpu,
        device_name: "Minimal Synthetic Adapter".into(),
        vendor: "Test".into(),
        vendor_id: 0,
        device_id: 0,
        architecture: "generic".into(),
        driver_version: "1.0".into(),
        device_class: GpuDeviceClass::SoftwareCpu,
        limits: GpuDeviceLimits::default(),
        features,
    }
}

#[test]
fn feature_negotiation_refuses_required_and_plans_optional_fallbacks() {
    let dev = minimal_device(GpuFeatureFlags::STORAGE_ATOMICS_U32);
    // Required missing feature MUST fail explicitly with E_GPU_UNSUPPORTED.
    let err = resolve_feature_plan(
        &dev,
        FeatureRequest {
            required: GpuFeatureFlags::MATRIX_UNITS,
            optional: GpuFeatureFlags::NONE,
        },
    )
    .unwrap_err();
    assert_eq!(err.kind, GpuErrorKind::Unsupported);

    // Optional missing features MUST record named portable fallbacks (never silent).
    let plan = resolve_feature_plan(
        &dev,
        FeatureRequest {
            required: GpuFeatureFlags::STORAGE_ATOMICS_U32,
            optional: GpuFeatureFlags::MATRIX_UNITS
                .union(GpuFeatureFlags::SUBGROUPS)
                .union(GpuFeatureFlags::HALF_FLOAT),
        },
    )
    .unwrap();
    assert!(plan.native_enabled.contains(GpuFeatureFlags::STORAGE_ATOMICS_U32));
    assert!(!plan.native_enabled.contains(GpuFeatureFlags::MATRIX_UNITS));
    assert!(plan
        .fallbacks
        .iter()
        .any(|(f, _, fb)| *f == GpuFeatureFlags::MATRIX_UNITS && *fb == FeatureFallback::TiledF32Matmul));
    assert!(plan
        .fallbacks
        .iter()
        .any(|(f, _, fb)| *f == GpuFeatureFlags::SUBGROUPS && *fb == FeatureFallback::WorkgroupTree));
    assert!(plan
        .fallbacks
        .iter()
        .any(|(f, _, fb)| *f == GpuFeatureFlags::HALF_FLOAT && *fb == FeatureFallback::Float32QuantizedToF16));
}

#[test]
fn sha256_matches_fips_180_4_vector_and_reflection_catches_tampering() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let mut m = GpuModule::new("refl_ok");
    let out = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "refl_ok".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(out).index(GpuExpr::Swizzle {
                base: Box::new(GpuExpr::Param(0)),
                components: vec![0],
            }),
            value: GpuExpr::Literal(GpuLiteral::U32(7)),
        }],
    });
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default()).unwrap();
    let ptx = emit_ptx(&m, "sm_80").unwrap();
    let rec1 = validate_bundle_reflection(&bundle, Some(&ptx), None).unwrap();
    let rec2 = validate_bundle_reflection(&bundle, Some(&ptx), None).unwrap();
    assert_eq!(rec1, rec2, "reflection hashes must be deterministic");

    // Corrupt SPIR-V magic -> E_GPU_SHADER_INVALID.
    let mut bad_spv = bundle.shaders.spirv_words.clone();
    bad_spv[0] ^= 0xdead_beef;
    assert_eq!(
        validate_spirv_words(&bad_spv, &["refl_ok"]).unwrap_err().kind,
        GpuErrorKind::ShaderInvalid
    );
    // Corrupt SPIR-V missing entry -> E_GPU_SHADER_INVALID.
    assert_eq!(
        validate_spirv_words(&bundle.shaders.spirv_words, &["missing"]).unwrap_err().kind,
        GpuErrorKind::ShaderInvalid
    );
    // Corrupt PTX -> E_GPU_SHADER_INVALID.
    assert_eq!(
        validate_ptx_text("invalid ptx", &["refl_ok"]).unwrap_err().kind,
        GpuErrorKind::ShaderInvalid
    );
}

#[test]
fn non_uniform_xor_partner_and_mixed_atomic_access_rejected() {
    // 1. Data-dependent XOR partner `i ^ data[i]` must be rejected (cannot prove involution).
    let mut m = GpuModule::new("bad_xor");
    let data = m.add_global(GpuGlobalVar {
        name: "data".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: "bad_xor".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "i".into(),
                ty: GpuType::u32(),
                init: GpuExpr::Swizzle { base: Box::new(GpuExpr::Param(0)), components: vec![0] },
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "partner".into(),
                ty: GpuType::u32(),
                init: GpuExpr::Binary {
                    op: GpuBinaryOp::BitXor,
                    lhs: Box::new(GpuExpr::Local(0)),
                    rhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(data)),
                        index: Box::new(GpuExpr::Local(0)),
                    }),
                },
                mutable: false,
            },
            GpuStmt::If {
                cond: GpuExpr::Binary {
                    op: GpuBinaryOp::Gt,
                    lhs: Box::new(GpuExpr::Local(1)),
                    rhs: Box::new(GpuExpr::Local(0)),
                },
                then_body: vec![GpuStmt::Assign {
                    target: GpuPlace::global(data).index(GpuExpr::Local(1)),
                    value: GpuExpr::Literal(GpuLiteral::U32(1)),
                }],
                else_body: Vec::new(),
            },
        ],
    });
    assert_eq!(
        validate_gpu_module(&m, &BackendLimits::default()).unwrap_err().kind,
        GpuErrorKind::DataRace
    );

    // 2. Mixing atomic and non-atomic access on the same global must fail with E_GPU_DATA_RACE.
    let mut m2 = GpuModule::new("mixed_atomic");
    let buf = m2.add_global(GpuGlobalVar {
        name: "buf".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::atomic_u32()),
        source_table: None,
        source_column: None,
    });
    m2.add_function(GpuFunction {
        name: "mixed_atomic".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![
            GpuStmt::Atomic {
                target: GpuPlace::global(buf).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                op: GpuAtomicOp::Add,
                value: GpuExpr::Literal(GpuLiteral::U32(1)),
                compare: None,
                result_local: None,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(buf).index(GpuExpr::Swizzle {
                    base: Box::new(GpuExpr::Param(0)),
                    components: vec![0],
                }),
                value: GpuExpr::Literal(GpuLiteral::U32(2)),
            },
        ],
    });
    assert_eq!(
        validate_gpu_module(&m2, &BackendLimits::default()).unwrap_err().kind,
        GpuErrorKind::DataRace
    );
}

#[test]
fn unavailable_native_backends_report_explicit_unsupported() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let d3d = root.join("target/slime-rt-gpu/slime_gpu_d3d12");
    if cfg!(not(target_os = "windows")) && d3d.exists() {
        let err = match NativeGpuDriver::spawn(&d3d) {
            Ok(_) => panic!("expected D3D12 probe to fail explicitly off Windows"),
            Err(e) => e,
        };
        assert_eq!(err.kind, GpuErrorKind::Unsupported);
    }
    let vk = root.join("target/slime-rt-gpu/slime_gpu_vulkan");
    if cfg!(target_os = "macos") && vk.exists() {
        let err = match NativeGpuDriver::spawn(&vk) {
            Ok(_) => panic!("expected Vulkan probe to fail explicitly without Vulkan SDK"),
            Err(e) => e,
        };
        assert_eq!(err.kind, GpuErrorKind::Unsupported);
    }
}
