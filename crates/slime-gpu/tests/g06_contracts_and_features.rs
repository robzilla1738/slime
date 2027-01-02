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

fn r2_simple_compute(name: &str, wg: [u32; 3], globals: Vec<GpuGlobalVar>, body: Vec<GpuStmt>) -> GpuModule {
    let mut m = GpuModule::new(name);
    for g in globals {
        m.add_global(g);
    }
    m.add_function(GpuFunction {
        name: name.into(),
        params: vec![
            GpuParam {
                mutable: false,
                name: "gid".into(),
                ty: GpuType::vec3u(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
            },
            GpuParam {
                mutable: false,
                name: "lid".into(),
                ty: GpuType::vec3u(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId)),
            },
            GpuParam {
                mutable: false,
                name: "wid".into(),
                ty: GpuType::vec3u(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::WorkgroupId)),
            },
        ],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some(wg),
        body,
    });
    m
}

fn r2_swz(param: u32, axis: u8) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(param)),
        components: vec![axis],
    }
}

fn r2_rw_buf(name: &str, binding: u32, ty: GpuType) -> GpuGlobalVar {
    GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space: GpuAddressSpace::StorageReadWrite,
        ty,
        source_table: None,
        source_column: None,
    }
}

fn r2_u32(v: u32) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::U32(v))
}

#[test]
fn round2_race_checker_rejects_all_false_negatives() {
    let limits = BackendLimits::default();
    let check_race_res = |label: &str, m: GpuModule| {
        let err = validate_gpu_module(&m, &limits)
            .expect_err(&format!("{label}: expected E_GPU_DATA_RACE, got Ok(())"));
        assert_eq!(err.kind, GpuErrorKind::DataRace, "{label}: {err}");
    };

    // 1. TextureStore at (0, 0) without global guard.
    check_race_res(
        "tex_const_coord",
        r2_simple_compute(
            "tex_const_coord",
            [64, 1, 1],
            vec![GpuGlobalVar {
                name: "img".into(),
                group: 0,
                binding: 0,
                space: GpuAddressSpace::Handle,
                ty: GpuType::Texture(GpuTextureKind::Storage2d {
                    format: GpuStorageFormat::R32Uint,
                    read: false,
                    write: true,
                }),
                source_table: None,
                source_column: None,
            }],
            vec![GpuStmt::TextureStore {
                texture: GpuExpr::Global(GpuGlobalId(0)),
                coord: GpuExpr::VectorCompose {
                    size: GpuVecSize::Bi,
                    scalar: GpuScalar::U32,
                    args: vec![r2_u32(0), r2_u32(0)],
                },
                value: GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::U32,
                    args: vec![r2_u32(1), r2_u32(0), r2_u32(0), r2_u32(1)],
                },
            }],
        ),
    );

    // 2. MatrixUnitMulAdd without single-invocation global guard.
    check_race_res(
        "matrix_unguarded",
        r2_simple_compute(
            "matrix_unguarded",
            [64, 1, 1],
            vec![
                r2_rw_buf("a", 0, GpuType::runtime_array(GpuType::f32())),
                r2_rw_buf("b", 1, GpuType::runtime_array(GpuType::f32())),
                r2_rw_buf("c", 2, GpuType::runtime_array(GpuType::f32())),
                r2_rw_buf("d", 3, GpuType::runtime_array(GpuType::f32())),
            ],
            vec![GpuStmt::MatrixUnitMulAdd {
                dst: GpuPlace::global(GpuGlobalId(3)),
                a: GpuPlace::global(GpuGlobalId(0)),
                b: GpuPlace::global(GpuGlobalId(1)),
                c: GpuPlace::global(GpuGlobalId(2)),
                m: 8,
                n: 8,
                k: 8,
            }],
        ),
    );

    // 3. out[gid.x * u.scale] when u.scale can be 0.
    let mut m_scale = GpuModule::new("gid_mul_uniform");
    let cfg_s = m_scale.add_struct(GpuStructDef {
        name: "Cfg".into(),
        is_copy: true,
        fields: vec![GpuStructField { name: "scale".into(), ty: GpuType::u32(), binding: None }],
    });
    let out_id = m_scale.add_global(r2_rw_buf("out", 0, GpuType::runtime_array(GpuType::u32())));
    let u_id = m_scale.add_global(GpuGlobalVar {
        name: "u".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_s),
        source_table: None,
        source_column: None,
    });
    m_scale.add_function(GpuFunction {
        name: "gid_mul_uniform".into(),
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
            target: GpuPlace::global(out_id).index(GpuExpr::Binary {
                op: GpuBinaryOp::Mul,
                lhs: Box::new(r2_swz(0, 0)),
                rhs: Box::new(GpuExpr::Field { base: Box::new(GpuExpr::Global(u_id)), index: 0 }),
            }),
            value: r2_u32(1),
        }],
    });
    check_race_res("gid_mul_uniform", m_scale);

    // 4. RAW shift race: v = out[gid.x + u.off]; out[gid.x] = v.
    let mut m_shift = GpuModule::new("gid_plus_uniform_raw");
    let cfg_s2 = m_shift.add_struct(GpuStructDef {
        name: "Cfg".into(),
        is_copy: true,
        fields: vec![GpuStructField { name: "off".into(), ty: GpuType::u32(), binding: None }],
    });
    let out2 = m_shift.add_global(r2_rw_buf("out", 0, GpuType::runtime_array(GpuType::u32())));
    let u2 = m_shift.add_global(GpuGlobalVar {
        name: "u".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_s2),
        source_table: None,
        source_column: None,
    });
    m_shift.add_function(GpuFunction {
        name: "gid_plus_uniform_raw".into(),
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
                name: "v".into(),
                ty: GpuType::u32(),
                init: GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(out2)),
                    index: Box::new(GpuExpr::Binary {
                        op: GpuBinaryOp::Add,
                        lhs: Box::new(r2_swz(0, 0)),
                        rhs: Box::new(GpuExpr::Field { base: Box::new(GpuExpr::Global(u2)), index: 0 }),
                    }),
                },
                mutable: false,
            },
            GpuStmt::Assign {
                target: GpuPlace::global(out2).index(r2_swz(0, 0)),
                value: GpuExpr::Local(0),
            },
        ],
    });
    check_race_res("gid_plus_uniform_raw", m_shift);

    // 5. out[wid.x + lid.x] and out[gid.x + gid.y] collide.
    check_race_res(
        "wid_plus_lid",
        r2_simple_compute(
            "wid_plus_lid",
            [64, 1, 1],
            vec![r2_rw_buf("out", 0, GpuType::runtime_array(GpuType::u32()))],
            vec![GpuStmt::Assign {
                target: GpuPlace::global(GpuGlobalId(0)).index(GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(r2_swz(2, 0)),
                    rhs: Box::new(r2_swz(1, 0)),
                }),
                value: r2_u32(1),
            }],
        ),
    );
    check_race_res(
        "gidx_plus_gidy",
        r2_simple_compute(
            "gidx_plus_gidy",
            [8, 8, 1],
            vec![r2_rw_buf("out", 0, GpuType::runtime_array(GpuType::u32()))],
            vec![GpuStmt::Assign {
                target: GpuPlace::global(GpuGlobalId(0)).index(GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(r2_swz(0, 0)),
                    rhs: Box::new(r2_swz(0, 1)),
                }),
                value: r2_u32(1),
            }],
        ),
    );

    // 6. workgroup_size(1, 1, 1) unguarded out[0] across multiple workgroups.
    check_race_res(
        "wg1_const_storage",
        r2_simple_compute(
            "wg1_const_storage",
            [1, 1, 1],
            vec![r2_rw_buf("out", 0, GpuType::runtime_array(GpuType::u32()))],
            vec![GpuStmt::Assign {
                target: GpuPlace::global(GpuGlobalId(0)).index(r2_u32(0)),
                value: r2_u32(1),
            }],
        ),
    );

    // 7. Distinct single-lane guards: lid.x == 0 writes tile[0], lid.x == 1 reads tile[0].
    check_race_res(
        "distinct_lane_guards",
        r2_simple_compute(
            "distinct_lane_guards",
            [64, 1, 1],
            vec![
                r2_rw_buf("out", 0, GpuType::runtime_array(GpuType::u32())),
                GpuGlobalVar {
                    name: "tile".into(),
                    group: 0,
                    binding: 0,
                    space: GpuAddressSpace::WorkGroup,
                    ty: GpuType::Array { elem: Box::new(GpuType::u32()), len: 64 },
                    source_table: None,
                    source_column: None,
                },
            ],
            vec![
                GpuStmt::If {
                    cond: GpuExpr::Binary { op: GpuBinaryOp::Eq, lhs: Box::new(r2_swz(1, 0)), rhs: Box::new(r2_u32(0)) },
                    then_body: vec![GpuStmt::Assign {
                        target: GpuPlace::global(GpuGlobalId(1)).index(r2_u32(0)),
                        value: r2_u32(7),
                    }],
                    else_body: Vec::new(),
                },
                GpuStmt::If {
                    cond: GpuExpr::Binary { op: GpuBinaryOp::Eq, lhs: Box::new(r2_swz(1, 0)), rhs: Box::new(r2_u32(1)) },
                    then_body: vec![GpuStmt::Assign {
                        target: GpuPlace::global(GpuGlobalId(0)).index(r2_swz(0, 0)),
                        value: GpuExpr::Index { base: Box::new(GpuExpr::Global(GpuGlobalId(1))), index: Box::new(r2_u32(0)) },
                    }],
                    else_body: Vec::new(),
                },
            ],
        ),
    );

    // 8. Helper callee writing out[0] must be checked.
    let mut m_helper = GpuModule::new("racy_helper");
    let h_out = m_helper.add_global(r2_rw_buf("out", 0, GpuType::runtime_array(GpuType::u32())));
    let h_fn = m_helper.add_function(GpuFunction {
        name: "write_zero".into(),
        params: Vec::new(),
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(h_out).index(r2_u32(0)),
            value: r2_u32(99),
        }],
    });
    m_helper.add_function(GpuFunction {
        name: "entry".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::Expr(GpuExpr::Call { func: h_fn, args: Vec::new() })],
    });
    check_race_res("racy_helper", m_helper);

    // 9. Storage WAW overlap: out[gid.x] = 1; out[gid.x + 1] = 2.
    check_race_res(
        "storage_waw",
        r2_simple_compute(
            "storage_waw",
            [64, 1, 1],
            vec![r2_rw_buf("out", 0, GpuType::runtime_array(GpuType::u32()))],
            vec![
                GpuStmt::Assign {
                    target: GpuPlace::global(GpuGlobalId(0)).index(r2_swz(0, 0)),
                    value: r2_u32(1),
                },
                GpuStmt::Assign {
                    target: GpuPlace::global(GpuGlobalId(0)).index(GpuExpr::Binary {
                        op: GpuBinaryOp::Add,
                        lhs: Box::new(r2_swz(0, 0)),
                        rhs: Box::new(r2_u32(1)),
                    }),
                    value: r2_u32(2),
                },
            ],
        ),
    );
}

#[derive(Default)]
struct MockState {
    next_fence: u64,
    submitted_queues: Vec<resources::QueueId>,
    polled_fences: Vec<u64>,
    waited_fences: Vec<u64>,
    released_ids: Vec<u32>,
}

struct MockDriver {
    info: GpuDeviceInfo,
    state: std::rc::Rc<std::cell::RefCell<MockState>>,
}

impl backend::GpuBackendDriver for MockDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }
    fn alloc_buffer(&mut self, _id: u32, _desc: &resources::BufferDesc) -> Result<(), GpuError> {
        Ok(())
    }
    fn release_buffer(&mut self, id: u32) -> Result<(), GpuError> {
        self.state.borrow_mut().released_ids.push(id);
        Ok(())
    }
    fn write_buffer(&mut self, _id: u32, _off: u64, _data: &[u8]) -> Result<(), GpuError> {
        Ok(())
    }
    fn read_buffer(&mut self, _id: u32, _off: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        Ok(vec![0u8; len as usize])
    }
    fn compile_pipeline(
        &mut self,
        pipeline_id: u32,
        entry_name: &str,
        workgroup_size: [u32; 3],
        _shader_bytes: &[u8],
    ) -> Result<backend::CompiledPipelineInfo, GpuError> {
        Ok(backend::CompiledPipelineInfo {
            pipeline_id,
            entry_name: entry_name.into(),
            workgroup_size,
        })
    }
    fn submit_dispatch(
        &mut self,
        queue: resources::QueueId,
        _pipeline_id: u32,
        _mode: backend::DispatchMode,
        _bindings: &[(u32, u64)],
        _wait_fences: &[u64],
        _record_timestamps: bool,
        _async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        let mut st = self.state.borrow_mut();
        st.submitted_queues.push(queue);
        st.next_fence += 100;
        Ok((st.next_fence, Some(1)))
    }
    fn poll_fence(&mut self, fence: u64) -> Result<backend::AsyncPollStatus<Option<u64>>, GpuError> {
        self.state.borrow_mut().polled_fences.push(fence);
        Ok(backend::AsyncPollStatus::Ready(Some(1)))
    }
    fn wait_fence(&mut self, fence: u64) -> Result<Option<u64>, GpuError> {
        self.state.borrow_mut().waited_fences.push(fence);
        Ok(Some(1))
    }
    fn recover_device(&mut self) -> Result<(), GpuError> {
        Ok(())
    }
}

#[test]
fn round2_backend_session_fences_deferred_release_tickets_and_lost_device() {
    use resources::{BufferDesc, BufferUsage, ByteSpan, MemoryKind, QueueId, SubmissionBinding, SubresourceSpan};

    // Multi-queue fence map keyed by (queue, value) + deferred release + forged ticket + device_lost.
    let mut info = minimal_device(GpuFeatureFlags::MULTI_QUEUE.union(GpuFeatureFlags::ASYNC_READBACK));
    info.limits.max_queues = 4;
    let st = std::rc::Rc::new(std::cell::RefCell::new(MockState::default()));
    let drv = MockDriver { info, state: st.clone() };
    let mut sess = backend::GpuExecutionSession::new(drv, 1024 * 1024, FeatureRequest::default()).unwrap();
    let pipe = sess.compile_pipeline("k", [64, 1, 1], b"").unwrap();
    let desc = BufferDesc {
        label: "b".into(),
        byte_size: 64,
        usage: BufferUsage::STORAGE.union(BufferUsage::MAP_READ),
        memory: MemoryKind::DeviceLocal,
    };
    let b0 = sess.create_buffer(desc.clone()).unwrap();
    let b1 = sess.create_buffer(desc).unwrap();
    let bind = |b| SubmissionBinding {
        buffer: b,
        span: SubresourceSpan::Bytes(ByteSpan::whole(64)),
        group: 0,
        binding: 0,
        access: exclusivity::GpuAccessMode::ReadWrite,
    };

    let s0 = sess.dispatch(QueueId(0), pipe, backend::DispatchMode::Direct([1, 1, 1]), &[bind(b0)], &[], false, true).unwrap();
    let s1 = sess.dispatch(QueueId(1), pipe, backend::DispatchMode::Direct([1, 1, 1]), &[bind(b1)], &[], false, true).unwrap();
    assert_eq!(s0.fence.value, 1);
    assert_eq!(s1.fence.value, 1);

    let t0 = sess.begin_async_readback(s0, b0, ByteSpan::new(0, 4)).unwrap();
    let t1 = sess.begin_async_readback(s1, b1, ByteSpan::new(0, 4)).unwrap();

    // Deferred release: must not free physical driver buffer while readback retains it.
    assert!(!sess.release_buffer(b0).unwrap());
    assert!(st.borrow().released_ids.is_empty());
    // Forged ticket span must fail with StaleHandle without consuming `t0`.
    let mut forged = t0;
    forged.span = ByteSpan::new(0, 64);
    assert_eq!(sess.poll_readback(forged).unwrap_err().kind, GpuErrorKind::StaleHandle);
    assert_eq!(sess.wait_readback(forged).unwrap_err().kind, GpuErrorKind::StaleHandle);

    assert!(matches!(sess.poll_readback(t0).unwrap(), backend::AsyncPollStatus::Ready(v) if v.len() == 4));
    assert_eq!(st.borrow().released_ids, vec![1]);
    assert!(matches!(sess.poll_readback(t1).unwrap(), backend::AsyncPollStatus::Ready(v) if v.len() == 4));
    assert_eq!(st.borrow().polled_fences, vec![100, 200]);

    // Device lost short-circuits wait_readback and poll_readback before touching driver.
    let b2 = sess.create_buffer(BufferDesc {
        label: "b2".into(),
        byte_size: 64,
        usage: BufferUsage::STORAGE.union(BufferUsage::MAP_READ),
        memory: MemoryKind::DeviceLocal,
    }).unwrap();
    let s2 = sess.dispatch(QueueId(0), pipe, backend::DispatchMode::Direct([1, 1, 1]), &[bind(b2)], &[], false, true).unwrap();
    let t2 = sess.begin_async_readback(s2, b2, ByteSpan::new(0, 4)).unwrap();
    sess.mark_device_lost("hang");
    assert_eq!(sess.poll_readback(t2).unwrap_err().kind, GpuErrorKind::DeviceLost);
    assert_eq!(sess.wait_readback(t2).unwrap_err().kind, GpuErrorKind::DeviceLost);
    assert_eq!(st.borrow().polled_fences, vec![100, 200]);
    assert!(st.borrow().waited_fences.is_empty());

    // SingleQueueFifo fallback remaps QueueId(2) -> QueueId(0) at the driver boundary.
    let mut info1 = minimal_device(GpuFeatureFlags::NONE);
    info1.limits.max_queues = 1;
    let st1 = std::rc::Rc::new(std::cell::RefCell::new(MockState::default()));
    let drv1 = MockDriver { info: info1, state: st1.clone() };
    let mut sess1 = backend::GpuExecutionSession::new(
        drv1,
        1024 * 1024,
        FeatureRequest { required: GpuFeatureFlags::NONE, optional: GpuFeatureFlags::MULTI_QUEUE },
    ).unwrap();
    let p1 = sess1.compile_pipeline("k", [64, 1, 1], b"").unwrap();
    let bx = sess1.create_buffer(BufferDesc {
        label: "bx".into(),
        byte_size: 64,
        usage: BufferUsage::STORAGE,
        memory: MemoryKind::DeviceLocal,
    }).unwrap();
    let _ = sess1.dispatch(QueueId(2), p1, backend::DispatchMode::Direct([1, 1, 1]), &[bind(bx)], &[], false, false).unwrap();
    assert_eq!(st1.borrow().submitted_queues, vec![QueueId(0)]);
}

#[test]
fn round2_probe_spoof_ptx_reflection_naga_and_f16() {
    // 1. PROBE JSON feature spoofing rejected.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = std::env::temp_dir().join(format!("slime_g06_fake_probe_{}.sh", std::process::id()));
        std::fs::write(
            &script,
            "#!/bin/sh\nread cmd\nif [ \"$cmd\" = \"PROBE\" ]; then echo 'OK {\"backend\":\"vulkan\",\"device_name\":\"spoof \\\"gpu\\\"\",\"vendor\":\"float64\",\"architecture\":\"subgroups\",\"driver_version\":\"1\",\"device_class\":\"CPU\",\"max_queues\":1,\"features\":[]}'; fi\nread cmd\necho 'OK bye'\n",
        ).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let drv = NativeGpuDriver::spawn(&script).unwrap();
        assert_eq!(drv.device_info().features, GpuFeatureFlags::NONE);
        assert_eq!(drv.device_info().device_name, "spoof \"gpu\"");
        drop(drv);
        let _ = std::fs::remove_file(&script);
    }

    // 2. Reflection: array<u32> vs array<f32> layout hashes differ; JSON escapes module name;
    //    comment-only MSL entry fails; SPIR-V schema/version/ghost entry rejected.
    let make_arr_mod = |elem: GpuType| {
        let mut m = r2_simple_compute(
            "arr_k",
            [64, 1, 1],
            vec![r2_rw_buf("out", 0, GpuType::runtime_array(elem))],
            vec![],
        );
        m.name = "bad\"name".into();
        m
    };
    let b_u32 = compile_gpu_module(&make_arr_mod(GpuType::u32()), &BackendLimits::default(), &CompileOptions::default()).unwrap();
    let b_f32 = compile_gpu_module(&make_arr_mod(GpuType::f32()), &BackendLimits::default(), &CompileOptions::default()).unwrap();
    let r_u32 = validate_bundle_reflection(&b_u32, None, None).unwrap();
    let r_f32 = validate_bundle_reflection(&b_f32, None, None).unwrap();
    assert_ne!(r_u32.layout_hash, r_f32.layout_hash);
    assert!(r_u32.to_json().contains("\"bad\\\"name\""));

    let mut bad_msl = b_u32.clone();
    bad_msl.shaders.msl = "#pragma METAL fp math_mode(safe)\n// arr_k\n".into();
    assert_eq!(validate_bundle_reflection(&bad_msl, None, None).unwrap_err().kind, GpuErrorKind::ShaderInvalid);

    let mut bad_spv = b_u32.shaders.spirv_words.clone();
    bad_spv[4] = 999;
    assert_eq!(validate_spirv_words(&bad_spv, &["arr_k"]).unwrap_err().kind, GpuErrorKind::ShaderInvalid);
    let mut bad_ver = b_u32.shaders.spirv_words.clone();
    bad_ver[1] = 0x0002_0000;
    assert_eq!(validate_spirv_words(&bad_ver, &["arr_k"]).unwrap_err().kind, GpuErrorKind::ShaderInvalid);

    // 3. PTX: bad sm_target, valid F16 mov.b16 literal (no 0H / 0x3c00), real warp shuffle, Floor, Break/Continue, unsupported stubs.
    let mut ptx_mod = r2_simple_compute(
        "ptx_check",
        [32, 1, 1],
        vec![
            r2_rw_buf("out", 0, GpuType::runtime_array(GpuType::f16())),
            r2_rw_buf("fout", 1, GpuType::runtime_array(GpuType::f32())),
            r2_rw_buf("uout", 2, GpuType::runtime_array(GpuType::u32())),
        ],
        vec![
            GpuStmt::SubgroupCollective {
                op: GpuSubgroupOp::Add,
                collective: GpuCollectiveOp::Reduce,
                value: r2_swz(0, 0),
                result_local: 0,
            },
            GpuStmt::Loop {
                body: vec![GpuStmt::Continue],
                continuing: vec![GpuStmt::Break],
            },
            GpuStmt::Assign {
                target: GpuPlace::global(GpuGlobalId(0)).index(r2_swz(0, 0)),
                value: GpuExpr::Literal(GpuLiteral::F16(0x3c00)),
            },
            GpuStmt::Assign {
                target: GpuPlace::global(GpuGlobalId(1)).index(r2_swz(0, 0)),
                value: GpuExpr::Math {
                    func: GpuMathFn::Floor,
                    args: vec![GpuExpr::Literal(GpuLiteral::F32(1.6))],
                },
            },
            GpuStmt::Assign {
                target: GpuPlace::global(GpuGlobalId(2)).index(r2_swz(0, 0)),
                value: GpuExpr::Local(0),
            },
        ],
    );
    assert!(emit_ptx(&ptx_mod, "sm_abc").is_err());
    let ptx_text = emit_ptx(&ptx_mod, "sm_80").unwrap();
    assert!(ptx_text.contains("mov.b16") && ptx_text.contains("15360"), "{ptx_text}");
    assert!(!ptx_text.contains("0H"), "PTX ISA 8.0 has no 0H float prefix:\n{ptx_text}");
    assert!(!ptx_text.contains("0x3c00"), "{ptx_text}");
    assert!(ptx_text.contains("st.global.b16"), "{ptx_text}");
    assert!(!ptx_text.contains("st.global.f16"), "{ptx_text}");
    assert!(ptx_text.contains("shfl.sync.bfly.b32"), "{ptx_text}");
    assert!(ptx_text.contains("cvt.rmi.f32.f32"), "{ptx_text}");
    assert!(ptx_text.contains("bra BB_loop_cont_"), "{ptx_text}");
    assert!(ptx_text.contains("bra BB_loop_end_"), "{ptx_text}");
    ptx_mod.functions[0].body.push(GpuStmt::Assign {
        target: GpuPlace::global(GpuGlobalId(1)).index(r2_swz(0, 0)),
        value: GpuExpr::Math { func: GpuMathFn::Tan, args: vec![GpuExpr::Literal(GpuLiteral::F32(1.0))] },
    });
    let ptx_tan = emit_ptx(&ptx_mod, "sm_80").unwrap();
    validate_ptx_text(&ptx_tan, &["ptx_check"]).unwrap();
    assert!(ptx_tan.contains("sin.approx.f32") && ptx_tan.contains("cos.approx.f32") && ptx_tan.contains("div.rn.f32"), "{ptx_tan}");
    ptx_mod.functions[0].body.push(GpuStmt::Assign {
        target: GpuPlace::global(GpuGlobalId(1)).index(r2_swz(0, 0)),
        value: GpuExpr::Math { func: GpuMathFn::Asin, args: vec![GpuExpr::Literal(GpuLiteral::F32(0.5))] },
    });
    assert_eq!(emit_ptx(&ptx_mod, "sm_80").unwrap_err().kind, GpuErrorKind::Unsupported);

    // 4. Naga: struct field `subgroup_size` must NOT prepend `enable subgroups;`;
    //    `atomic<i32>` CompareExchange must compile cleanly across all 4 backends;
    //    `f16` emits `quantizeToF16`.
    let mut sg_field = GpuModule::new("sg_field");
    let st_id = sg_field.add_struct(GpuStructDef {
        name: "S".into(),
        is_copy: true,
        fields: vec![GpuStructField { name: "subgroup_size".into(), ty: GpuType::u32(), binding: None }],
    });
    let sg_u = sg_field.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(st_id),
        source_table: None,
        source_column: None,
    });
    let sg_out = sg_field.add_global(r2_rw_buf("out", 1, GpuType::runtime_array(GpuType::u32())));
    sg_field.add_function(GpuFunction {
        name: "sg_field".into(),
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
            target: GpuPlace::global(sg_out).index(r2_swz(0, 0)),
            value: GpuExpr::Field { base: Box::new(GpuExpr::Global(sg_u)), index: 0 },
        }],
    });
    let sg_bundle = compile_gpu_module(&sg_field, &BackendLimits::default(), &CompileOptions::default()).unwrap();
    assert!(!sg_bundle.shaders.wgsl.starts_with("enable subgroups;"));

    let i32_cas = r2_simple_compute(
        "i32_cas",
        [64, 1, 1],
        vec![r2_rw_buf("a", 0, GpuType::runtime_array(GpuType::Atomic(GpuScalar::I32)))],
        vec![GpuStmt::Atomic {
            target: GpuPlace::global(GpuGlobalId(0)).index(r2_u32(0)),
            op: GpuAtomicOp::CompareExchange,
            value: GpuExpr::Literal(GpuLiteral::I32(-5)),
            compare: Some(GpuExpr::Literal(GpuLiteral::I32(3))),
            result_local: None,
        }],
    );
    let i32_bundle = compile_gpu_module(&i32_cas, &BackendLimits::default(), &CompileOptions::default()).unwrap();
    assert!(i32_bundle.shaders.hlsl.contains("InterlockedCompareExchange("));

    let f16_mod = r2_simple_compute(
        "f16_q",
        [64, 1, 1],
        vec![r2_rw_buf("o", 0, GpuType::runtime_array(GpuType::f16()))],
        vec![GpuStmt::Assign {
            target: GpuPlace::global(GpuGlobalId(0)).index(r2_swz(0, 0)),
            value: GpuExpr::Binary {
                op: GpuBinaryOp::Add,
                lhs: Box::new(GpuExpr::Literal(GpuLiteral::F16(0x3c00))),
                rhs: Box::new(GpuExpr::Literal(GpuLiteral::F16(0x3800))),
            },
        }],
    );
    let f16_bundle = compile_gpu_module(&f16_mod, &BackendLimits::default(), &CompileOptions::with_features(GpuFeatureFlags::HALF_FLOAT)).unwrap();
    assert!(f16_bundle.shaders.wgsl.contains("quantizeToF16"));
    let f16_col = &f16_bundle.manifest.storage_columns[0];
    assert_eq!(f16_col.elem_type, "f16");
    assert_eq!((f16_col.elem_size, f16_col.elem_align, f16_col.elem_stride), (4, 4, 4));
    let f16_ptx = emit_ptx(&f16_mod, "sm_80").unwrap();
    assert!(f16_ptx.contains(", 2;"), "native PTX .f16 must retain 2-byte stride:\n{f16_ptx}");
}

#[test]
fn g06_d3d12_probe_is_honest_and_ptx_lowers_fields_vectors_and_valid_opcodes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let d3d_src = std::fs::read_to_string(root.join("runtime/slime-rt-gpu/slime_gpu_d3d12.c")).unwrap();
    for required in [
        "D3D12_FEATURE_DATA_D3D12_OPTIONS1",
        "D3D12_FEATURE_DATA_ARCHITECTURE1",
        "ID3D12Device_CheckFeatureSupport",
        ".max_queues = SLIME_GPU_MAX_QUEUES,",
        ".subgroup_size = sg,",
        "D3D12_QUERY_HEAP_TYPE_TIMESTAMP",
        "GetTimestampFrequency",
        "for (int i = 0; i < SLIME_GPU_MAX_QUEUES; i++) d3d_idle_q(g_queues[i]);",
        "do_create_tex",
        "do_read_tex",
        "do_render_quad",
        "do_math_mode",
    ] {
        assert!(d3d_src.contains(required), "D3D12 source missing real capability/feature `{required}`");
    }
    for fake in [
        "storage_atomics_f32",
        "matrix_units",
        "float64",
        "half_float",
        "storage_textures",
        "subgroups",
        "subgroup_ballot",
        "subgroup_arithmetic",
        "subgroup_shuffle",
        "int64",
        "ray_query",
    ] {
        assert!(
            !d3d_src.contains(&format!("\\\"{fake}\\\"")),
            "D3D12 source must not advertise unimplemented feature `{fake}`"
        );
    }

    // 1. Struct Field under Std140 (padded offsets: 0, 16, 32, 40) + Std430 Array<Struct> Assign/Read.
    let mut mf = GpuModule::new("ptx_fields_vecs");
    let cfg_s = mf.add_struct(GpuStructDef {
        name: "Cfg".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "count".into(), ty: GpuType::u32(), binding: None },
            GpuStructField { name: "scale".into(), ty: GpuType::vec4(), binding: None },
            GpuStructField { name: "bias".into(), ty: GpuType::f32(), binding: None },
            GpuStructField { name: "pair".into(), ty: GpuType::vec2u(), binding: None },
        ],
    });
    let cfg = mf.add_global(GpuGlobalVar {
        name: "cfg".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(cfg_s),
        source_table: None,
        source_column: None,
    });
    let out4 = mf.add_global(r2_rw_buf("out4", 1, GpuType::runtime_array(GpuType::vec4u())));
    let out3 = mf.add_global(r2_rw_buf("out3", 2, GpuType::runtime_array(GpuType::vec3())));
    let out_s = mf.add_global(r2_rw_buf("out_s", 3, GpuType::runtime_array(GpuType::Struct(cfg_s))));
    let out_u = mf.add_global(r2_rw_buf("out_u", 4, GpuType::runtime_array(GpuType::u32())));
    let smem = mf.add_workgroup_var("sm", GpuType::array(GpuType::atomic_u32(), 4));
    mf.add_function(GpuFunction {
        name: "ptx_fields_vecs".into(),
        params: vec![
            GpuParam {
                mutable: false,
                name: "gid".into(),
                ty: GpuType::vec3u(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
            },
            GpuParam {
                mutable: false,
                name: "lid".into(),
                ty: GpuType::vec3u(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId)),
            },
        ],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "gi".into(),
                ty: GpuType::u32(),
                init: r2_swz(0, 0),
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "cnt".into(),
                ty: GpuType::u32(),
                init: GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 0 },
                mutable: false,
            },
            GpuStmt::Let {
                id: 2,
                name: "ok".into(),
                ty: GpuType::bool(),
                init: GpuExpr::Binary {
                    op: GpuBinaryOp::Lt,
                    lhs: Box::new(GpuExpr::Local(0)),
                    rhs: Box::new(GpuExpr::Local(1)),
                },
                mutable: false,
            },
            GpuStmt::Let {
                id: 3,
                name: "sc".into(),
                ty: GpuType::vec4(),
                init: GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 1 },
                mutable: false,
            },
            GpuStmt::Let {
                id: 4,
                name: "bias".into(),
                ty: GpuType::f32(),
                init: GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 2 },
                mutable: false,
            },
            GpuStmt::Let {
                id: 5,
                name: "pr".into(),
                ty: GpuType::vec2u(),
                init: GpuExpr::Field { base: Box::new(GpuExpr::Global(cfg)), index: 3 },
                mutable: false,
            },
            GpuStmt::Let {
                id: 6,
                name: "bal".into(),
                ty: GpuType::vec4u(),
                init: GpuExpr::VectorCompose {
                    size: GpuVecSize::Quad,
                    scalar: GpuScalar::U32,
                    args: vec![r2_u32(0)],
                },
                mutable: true,
            },
            GpuStmt::SubgroupBallot { predicate: Some(GpuExpr::Local(2)), result_local: 6 },
            GpuStmt::If {
                cond: GpuExpr::Unary { op: GpuUnaryOp::Not, expr: Box::new(GpuExpr::Local(2)) },
                then_body: vec![GpuStmt::Assign {
                    target: GpuPlace::global(out_u).index(GpuExpr::Local(0)),
                    value: GpuExpr::Select {
                        cond: Box::new(GpuExpr::Local(2)),
                        then_val: Box::new(GpuExpr::Swizzle { base: Box::new(GpuExpr::Local(6)), components: vec![0] }),
                        else_val: Box::new(GpuExpr::Swizzle { base: Box::new(GpuExpr::Local(6)), components: vec![1] }),
                    },
                }],
                else_body: Vec::new(),
            },
            GpuStmt::Assign {
                target: GpuPlace::global(out4).index(GpuExpr::Local(0)),
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(out4)),
                        index: Box::new(GpuExpr::Local(0)),
                    }),
                    rhs: Box::new(GpuExpr::VectorCompose {
                        size: GpuVecSize::Quad,
                        scalar: GpuScalar::U32,
                        args: vec![
                            GpuExpr::Swizzle { base: Box::new(GpuExpr::Local(5)), components: vec![1] },
                            GpuExpr::Local(1),
                            GpuExpr::Swizzle { base: Box::new(GpuExpr::Local(6)), components: vec![0] },
                            GpuExpr::Cast { expr: Box::new(GpuExpr::Local(4)), to: GpuScalar::U32 },
                        ],
                    }),
                },
            },
            GpuStmt::Assign {
                target: GpuPlace::global(out3).index(GpuExpr::Local(0)),
                value: GpuExpr::VectorCompose {
                    size: GpuVecSize::Tri,
                    scalar: GpuScalar::F32,
                    args: vec![
                        GpuExpr::Swizzle { base: Box::new(GpuExpr::Local(3)), components: vec![2] },
                        GpuExpr::Local(4),
                        GpuExpr::Cast { expr: Box::new(GpuExpr::Local(0)), to: GpuScalar::F32 },
                    ],
                },
            },
            GpuStmt::Assign {
                target: GpuPlace::global(out_s).index(GpuExpr::Local(0)).field(2),
                value: GpuExpr::Local(4),
            },
            GpuStmt::Let {
                id: 7,
                name: "sh_v".into(),
                ty: GpuType::u32(),
                init: r2_u32(0),
                mutable: true,
            },
            GpuStmt::Atomic {
                target: GpuPlace::global(smem).index(r2_u32(0)),
                op: GpuAtomicOp::Store,
                value: r2_u32(7),
                compare: None,
                result_local: None,
            },
            GpuStmt::Atomic {
                target: GpuPlace::global(smem).index(r2_u32(0)),
                op: GpuAtomicOp::Load,
                value: r2_u32(0),
                compare: None,
                result_local: Some(7),
            },
            GpuStmt::Atomic {
                target: GpuPlace::global(smem).index(r2_u32(0)),
                op: GpuAtomicOp::Or,
                value: r2_u32(1),
                compare: None,
                result_local: None,
            },
            GpuStmt::Atomic {
                target: GpuPlace::global(smem).index(r2_u32(0)),
                op: GpuAtomicOp::Xor,
                value: r2_u32(2),
                compare: None,
                result_local: None,
            },
            GpuStmt::Atomic {
                target: GpuPlace::global(out_u).index(GpuExpr::Local(0)),
                op: GpuAtomicOp::Exchange,
                value: GpuExpr::Local(7),
                compare: None,
                result_local: None,
            },
            GpuStmt::Let {
                id: 8,
                name: "sg_v".into(),
                ty: GpuType::u32(),
                init: r2_u32(0),
                mutable: true,
            },
            GpuStmt::If {
                cond: GpuExpr::Local(2),
                then_body: vec![GpuStmt::SubgroupShuffle {
                    mode: GpuShuffleMode::ShuffleUp,
                    value: GpuExpr::Local(0),
                    lane_or_mask: Some(r2_u32(1)),
                    result_local: 8,
                }],
                else_body: Vec::new(),
            },
            GpuStmt::Assign {
                target: GpuPlace::global(out_u).index(GpuExpr::Local(0)),
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Local(8)),
                    rhs: Box::new(GpuExpr::Cast {
                        expr: Box::new(GpuExpr::Cast {
                            expr: Box::new(GpuExpr::Cast {
                                expr: Box::new(GpuExpr::Literal(GpuLiteral::F16(0x3c00))),
                                to: GpuScalar::F32,
                            }),
                            to: GpuScalar::I32,
                        }),
                        to: GpuScalar::U32,
                    }),
                },
            },
        ],
    });
    let ptx = emit_ptx(&mf, "sm_80").unwrap();
    validate_ptx_text(&ptx, &["ptx_fields_vecs"]).unwrap();
    assert!(ptx.contains(", 16;"), "Std140 vec4 offset 16 / vec3 stride 16 missing:\n{ptx}");
    assert!(ptx.contains(", 32;"), "Std140 bias offset 32 missing:\n{ptx}");
    assert!(ptx.contains(", 40;"), "Std140 vec2u offset 40 missing:\n{ptx}");
    assert!(ptx.contains("ld.global.v4.f32"), "{ptx}");
    assert!(ptx.contains("ld.global.v2.u32"), "{ptx}");
    assert!(ptx.contains("ld.global.v4.u32"), "{ptx}");
    assert!(ptx.contains("st.global.v4.u32"), "{ptx}");
    assert!(ptx.contains("+4]") && ptx.contains("+8]"), "vec3 scalar stores missing:\n{ptx}");
    assert!(ptx.contains("st.release.cta.shared.u32"), "{ptx}");
    assert!(ptx.contains("ld.acquire.cta.shared.u32"), "{ptx}");
    assert!(!ptx.contains(".shared.acquire."), "{ptx}");
    assert!(!ptx.contains(".shared.release."), "{ptx}");
    assert!(!ptx.contains(".global.acquire."), "{ptx}");
    assert!(!ptx.contains(".global.release."), "{ptx}");
    assert!(!ptx.contains("0xffffffff"), "must use activemask.b32 instead of hardcoded 0xffffffff:\n{ptx}");
    assert!(ptx.contains("activemask.b32"), "{ptx}");
    assert!(ptx.contains("atom.shared.or.b32"), "{ptx}");
    assert!(ptx.contains("atom.shared.xor.b32"), "{ptx}");
    assert!(ptx.contains("atom.global.exch.b32"), "{ptx}");
    assert!(ptx.contains("cvt.rzi.sat.u32.f32"), "{ptx}");
    assert!(ptx.contains("cvt.rzi.sat.s32.f32"), "{ptx}");
    assert!(ptx.contains("cvt.f32.f16"), "{ptx}");
    assert!(!ptx.contains("cvt.rn.f32.f16"), "{ptx}");
    assert!(!ptx.contains("cvt.rn.u32.s32"), "{ptx}");
    assert!(ptx.contains("shfl.sync.up.b32"), "{ptx}");
    assert!(!ptx.contains(".reg .pred %p<32>;"), "{ptx}");
    // Verify no `.pred` register is ever passed to integer/memory instructions or setp source operands.
    for line in ptx.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("setp.ne.u32 ") {
            for src in rest.split(',').skip(1) {
                assert!(!src.contains("%p"), "predicate reg used as setp src: {t}\n{ptx}");
            }
        } else if t.starts_with("and.b32 ") || t.starts_with("or.b32 ") || t.starts_with("xor.b32 ") || t.starts_with("st.") {
            assert!(!t.contains("%p"), "predicate reg used in non-pred op: {t}\n{ptx}");
        }
    }

    // 2. Honest E_GPU_UNSUPPORTED on unimplemented PTX struct f16 field & vec f16 buffers.
    let mut bad_f16_s = GpuModule::new("ptx_bad_f16_s");
    let hs = bad_f16_s.add_struct(GpuStructDef {
        name: "H".into(),
        is_copy: true,
        fields: vec![GpuStructField { name: "h".into(), ty: GpuType::f16(), binding: None }],
    });
    let hg = bad_f16_s.add_global(GpuGlobalVar {
        name: "h".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(hs),
        source_table: None,
        source_column: None,
    });
    let ho = bad_f16_s.add_global(r2_rw_buf("o", 1, GpuType::runtime_array(GpuType::f16())));
    bad_f16_s.add_function(GpuFunction {
        name: "k".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(ho).index(r2_swz(0, 0)),
            value: GpuExpr::Field { base: Box::new(GpuExpr::Global(hg)), index: 0 },
        }],
    });
    assert_eq!(emit_ptx(&bad_f16_s, "sm_80").unwrap_err().kind, GpuErrorKind::Unsupported);

    // 3. R1 regression checks: immediate-free st.v4, f16 selp.b16/mov.b16, array<f16> in struct, 3D LocalInvocationIndex, smem RuntimeArray.
    let mut vec_lit = r2_simple_compute(
        "vec_lit_ballot",
        [32, 1, 1],
        vec![r2_rw_buf("out", 0, GpuType::runtime_array(GpuType::vec4u()))],
        vec![
            GpuStmt::SubgroupBallot { predicate: None, result_local: 9 },
            GpuStmt::Assign {
                target: GpuPlace::global(GpuGlobalId(0)).index(r2_swz(0, 0)),
                value: GpuExpr::Local(9),
            },
        ],
    );
    let vl_ptx = emit_ptx(&vec_lit, "sm_80").unwrap();
    assert!(vl_ptx.contains("st.global.v4.u32") && !vl_ptx.contains(", 0,") && !vl_ptx.contains(", 0}"), "{vl_ptx}");
    vec_lit.functions[0].params.push(GpuParam {
        mutable: false,
        name: "lidx".into(),
        ty: GpuType::u32(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationIndex)),
    });
    vec_lit.functions[0].body.push(GpuStmt::Assign {
        target: GpuPlace::global(GpuGlobalId(0)).index(r2_swz(0, 0)),
        value: GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::U32,
            args: vec![GpuExpr::Param(3), r2_u32(1), r2_u32(2), r2_u32(3)],
        },
    });
    let vl_ptx2 = emit_ptx(&vec_lit, "sm_80").unwrap();
    assert!(vl_ptx2.contains("%tid.z") && vl_ptx2.contains("%ntid.y"), "3D LocalInvocationIndex missing:\n{vl_ptx2}");
    for line in vl_ptx2.lines().filter(|l| l.contains("st.global.v4.")) {
        let brace = line.split('{').nth(1).unwrap().split('}').next().unwrap();
        for tok in brace.split(',') {
            assert!(tok.trim().starts_with('%'), "immediate in vector store list: {line}");
        }
    }

    let f16_sel = r2_simple_compute(
        "f16_sel",
        [32, 1, 1],
        vec![r2_rw_buf("ho", 0, GpuType::runtime_array(GpuType::f16()))],
        vec![GpuStmt::Assign {
            target: GpuPlace::global(GpuGlobalId(0)).index(r2_swz(0, 0)),
            value: GpuExpr::Select {
                cond: Box::new(GpuExpr::Literal(GpuLiteral::Bool(true))),
                then_val: Box::new(GpuExpr::Literal(GpuLiteral::F16(0x3c00))),
                else_val: Box::new(GpuExpr::Literal(GpuLiteral::F16(0x4000))),
            },
        }],
    );
    let fs_ptx = emit_ptx(&f16_sel, "sm_80").unwrap();
    assert!(fs_ptx.contains("selp.b16") && fs_ptx.contains("st.global.b16"), "{fs_ptx}");
    assert!(!fs_ptx.contains("selp.f16") && !fs_ptx.contains("ld.global.f16") && !fs_ptx.contains("st.global.f16") && !fs_ptx.contains("0H"), "{fs_ptx}");

    let mut bad_arr_f16_s = GpuModule::new("bad_arr_f16_s");
    let afs = bad_arr_f16_s.add_struct(GpuStructDef {
        name: "S".into(),
        is_copy: true,
        fields: vec![
            GpuStructField { name: "a".into(), ty: GpuType::array(GpuType::f16(), 4), binding: None },
            GpuStructField { name: "b".into(), ty: GpuType::u32(), binding: None },
        ],
    });
    let afg = bad_arr_f16_s.add_global(GpuGlobalVar {
        name: "s".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::Struct(afs),
        source_table: None,
        source_column: None,
    });
    let afo = bad_arr_f16_s.add_global(r2_rw_buf("o", 1, GpuType::runtime_array(GpuType::u32())));
    bad_arr_f16_s.add_function(GpuFunction {
        name: "k".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(afo).index(r2_swz(0, 0)),
            value: GpuExpr::Field { base: Box::new(GpuExpr::Global(afg)), index: 1 },
        }],
    });
    assert_eq!(emit_ptx(&bad_arr_f16_s, "sm_80").unwrap_err().kind, GpuErrorKind::Unsupported);

    let mut bad_smem = r2_simple_compute("bad_smem", [32, 1, 1], vec![], vec![]);
    bad_smem.add_workgroup_var("dyn_sm", GpuType::runtime_array(GpuType::u32()));
    assert!(emit_ptx(&bad_smem, "sm_80").is_err(), "unsized workgroup var must fail instead of smem[64]");
}
