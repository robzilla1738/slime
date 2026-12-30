#![allow(clippy::unwrap_used, clippy::too_many_lines)]

//! Independent blind adversarial review suite for G06:
//! - Race-check soundness (`E_GPU_DATA_RACE`): texture stores, matrix-unit dst,
//!   uniform zero/offset indexing, `wid + lid`, `gid.x + gid.y`, `@workgroup_size(1)`
//!   const writes, distinct single-lane guards without barriers, helper calls, WAW.
//! - Backend session lifecycle (`GpuExecutionSession`): multi-queue fence map
//!   aliasing, deferred driver buffer release, forged ticket & device-lost readback,
//!   single-queue fallback remapping.
//! - Native runtime protocol (`NativeGpuDriver` + real Apple Metal 4 on macOS):
//!   feature-name spoofing in `PROBE` JSON, silent binding truncation (> 30),
//!   real GPU lane-by-lane parity + tail guard sentinels, explicit `E_GPU_UNSUPPORTED`
//!   for Vulkan/D3D12 stubs on macOS.
//! - Reflection, SHA-256 provenance, WGSL `enable subgroups;` false trigger,
//!   direct PTX functional codegen checks (not stubs / invalid literals), and
//!   `f16` layout/quantization consistency.

use std::collections::{BTreeMap, VecDeque};

use slime_gpu::{
    compile_gpu_module, compute_type_layout, emit_ptx, resolve_feature_plan,
    validate_bundle_reflection, validate_compute_races, validate_spirv_words, AsyncPollStatus,
    BackendLimits, BufferDesc, BufferUsage, ByteSpan, CompileOptions, CompiledPipelineInfo,
    DispatchMode, FeatureFallback, FeatureRequest, GpuAddressSpace, GpuAtomicOp,
    GpuBackendDriver, GpuBackendKind, GpuBarrier, GpuBinaryOp, GpuBuiltin, GpuCollectiveOp,
    GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuError, GpuErrorKind, GpuExecutionSession,
    GpuExpr, GpuFeatureFlags, GpuFunction, GpuGlobalId, GpuGlobalVar, GpuIoBinding, GpuLiteral,
    GpuMathFn, GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuStmt,
    GpuStorageFormat, GpuStructDef, GpuStructField, GpuSubgroupOp, GpuTextureKind, GpuType,
    LayoutRule, MemoryKind, QueueId, SubmissionBinding, SubresourceSpan,
};

fn storage_rw(m: &mut GpuModule, name: &str, binding: u32, elem: GpuType) -> GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::RuntimeArray { elem: Box::new(elem) },
        source_table: None,
        source_column: None,
    })
}

fn storage_ro(m: &mut GpuModule, name: &str, binding: u32, elem: GpuType) -> GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::RuntimeArray { elem: Box::new(elem) },
        source_table: None,
        source_column: None,
    })
}

fn wg_array(m: &mut GpuModule, name: &str, elem: GpuType, len: u32) -> GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::WorkGroup,
        ty: GpuType::Array { elem: Box::new(elem), len },
        source_table: None,
        source_column: None,
    })
}

fn uniform_u32_struct(m: &mut GpuModule, name: &str, binding: u32) -> GpuGlobalId {
    let sid = m.add_struct(GpuStructDef {
        name: format!("{name}_s"),
        fields: vec![GpuStructField {
            name: "v".into(),
            ty: GpuType::u32(),
            binding: None,
        }],
        is_copy: true,
    });
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(sid),
        source_table: None,
        source_column: None,
    })
}

fn builtin_param(name: &str, b: GpuBuiltin) -> GpuParam {
    GpuParam {
        mutable: false,
        name: name.into(),
        ty: match b {
            GpuBuiltin::LocalInvocationIndex
            | GpuBuiltin::SubgroupSize
            | GpuBuiltin::SubgroupInvocationId
            | GpuBuiltin::SubgroupId
            | GpuBuiltin::NumSubgroups => GpuType::u32(),
            _ => GpuType::vec3u(),
        },
        binding: Some(GpuIoBinding::Builtin(b)),
    }
}

fn lane_x(param_idx: u32) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(param_idx)),
        components: vec![0],
    }
}

fn lane_y(param_idx: u32) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(param_idx)),
        components: vec![1],
    }
}

fn bin(op: GpuBinaryOp, lhs: GpuExpr, rhs: GpuExpr) -> GpuExpr {
    GpuExpr::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
    }
}

fn load_idx(g: GpuGlobalId, idx: GpuExpr) -> GpuExpr {
    GpuExpr::Index {
        base: Box::new(GpuExpr::Global(g)),
        index: Box::new(idx),
    }
}

fn store_idx(g: GpuGlobalId, idx: GpuExpr, value: GpuExpr) -> GpuStmt {
    GpuStmt::Assign {
        target: GpuPlace::global(g).index(idx),
        value,
    }
}

fn compute_fn(name: &str, wg: [u32; 3], params: Vec<GpuParam>, body: Vec<GpuStmt>) -> GpuFunction {
    GpuFunction {
        name: name.into(),
        params,
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some(wg),
        body,
    }
}

// =========================================================================
// Controls (baseline passing contracts)
// =========================================================================

#[test]
fn control_valid_disjoint_and_feature_contracts_hold() {
    let mut m = GpuModule::new("ctrl_disjoint");
    let inp = storage_ro(&mut m, "inp", 0, GpuType::u32());
    let out = storage_rw(&mut m, "out", 1, GpuType::u32());
    let tile = wg_array(&mut m, "tile", GpuType::u32(), 64);
    m.add_function(compute_fn(
        "rev_tile",
        [64, 1, 1],
        vec![
            builtin_param("lid", GpuBuiltin::LocalInvocationId),
            builtin_param("gid", GpuBuiltin::GlobalInvocationId),
        ],
        vec![
            store_idx(tile, lane_x(0), load_idx(inp, lane_x(1))),
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            store_idx(out, lane_x(1), load_idx(tile, bin(GpuBinaryOp::Sub, GpuExpr::Literal(GpuLiteral::U32(63)), lane_x(0)))),
        ],
    ));
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("valid barrier-synchronized kernel must compile");
    let r1 = validate_bundle_reflection(&bundle, None, None).expect("reflection ok");
    let r2 = validate_bundle_reflection(&bundle, None, None).expect("reflection repeat ok");
    assert_eq!(r1, r2);

    // Mutating element type changes layout hash & shader hashes.
    let mut m2 = m.clone();
    m2.globals[1].ty = GpuType::RuntimeArray { elem: Box::new(GpuType::f32()) };
    m2.functions[0].body[2] = store_idx(out, lane_x(1), GpuExpr::Cast {
        expr: Box::new(load_idx(tile, bin(GpuBinaryOp::Sub, GpuExpr::Literal(GpuLiteral::U32(63)), lane_x(0)))),
        to: GpuScalar::F32,
    });
    let b2 = compile_gpu_module(&m2, &BackendLimits::default(), &CompileOptions::default()).unwrap();
    let r3 = validate_bundle_reflection(&b2, None, None).unwrap();
    assert_ne!(r1.wgsl_hash, r3.wgsl_hash);

    // Feature negotiation contract.
    let limited = GpuDeviceInfo {
        backend: GpuBackendKind::CpuOracle,
        device_name: "oracle".into(),
        vendor: "Slime".into(),
        vendor_id: 0,
        device_id: 0,
        architecture: "cpu".into(),
        driver_version: "0.1".into(),
        device_class: GpuDeviceClass::SoftwareCpu,
        limits: GpuDeviceLimits::default(),
        features: GpuFeatureFlags::NONE,
    };
    assert!(!limited.is_physical_hardware());
    let err = resolve_feature_plan(
        &limited,
        FeatureRequest { required: GpuFeatureFlags::SUBGROUPS, optional: GpuFeatureFlags::NONE },
    )
    .unwrap_err();
    assert_eq!(err.kind, GpuErrorKind::Unsupported);
    let plan = resolve_feature_plan(
        &limited,
        FeatureRequest {
            required: GpuFeatureFlags::NONE,
            optional: GpuFeatureFlags::MATRIX_UNITS.union(GpuFeatureFlags::SUBGROUPS),
        },
    )
    .unwrap();
    assert!(plan.fallbacks.iter().any(|(f, _, fb)| *f == GpuFeatureFlags::MATRIX_UNITS && *fb == FeatureFallback::TiledF32Matmul));
    assert!(plan.fallbacks.iter().any(|(f, _, fb)| *f == GpuFeatureFlags::SUBGROUPS && *fb == FeatureFallback::WorkgroupTree));
    let no_fb = resolve_feature_plan(
        &limited,
        FeatureRequest { required: GpuFeatureFlags::NONE, optional: GpuFeatureFlags::STORAGE_ATOMICS_U32 },
    )
    .unwrap_err();
    assert_eq!(no_fb.kind, GpuErrorKind::Unsupported);
}

#[test]
fn control_webgl2_export_preserved_and_compute_rejected() {
    let mut m = GpuModule::new("ctrl_gl");
    let v_out = m.add_struct(GpuStructDef {
        name: "VOut".into(),
        fields: vec![GpuStructField {
            name: "pos".into(),
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
        }],
        is_copy: true,
    });
    m.add_function(GpuFunction {
        name: "vs".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "vi".into(),
            ty: GpuType::u32(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::VertexIndex)),
        }],
        ret: GpuReturn { ty: GpuType::Struct(v_out), binding: None },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::StructCompose {
            struct_id: v_out,
            args: vec![GpuExpr::VectorCompose {
                size: slime_gpu::GpuVecSize::Quad,
                scalar: GpuScalar::F32,
                args: vec![GpuExpr::Literal(GpuLiteral::F32(0.0))],
            }],
        }))],
    });
    m.add_function(GpuFunction {
        name: "fs".into(),
        params: vec![],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: slime_gpu::GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![GpuExpr::Literal(GpuLiteral::F32(1.0))],
        }))],
    });
    let mut bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default()).unwrap();
    let glsl = bundle.emit_glsl_es("ctrl_gl").expect("webgl2 export must succeed");
    assert_eq!(glsl.len(), 2);
    assert!(glsl[0].source.starts_with("#version 300 es"));
    assert!(bundle.manifest.to_json().contains("\"clip_space\":\"preserve\""));
    validate_bundle_reflection(&bundle, None, Some(&glsl)).unwrap();

    // Compute-only module must be explicitly refused for WebGL2.
    let mut mc = GpuModule::new("ctrl_compute_only");
    let out = storage_rw(&mut mc, "out", 0, GpuType::u32());
    mc.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(out, lane_x(0), GpuExpr::Literal(GpuLiteral::U32(1)))],
    ));
    let mut bc = compile_gpu_module(&mc, &BackendLimits::default(), &CompileOptions::default()).unwrap();
    assert!(bc.emit_glsl_es("ctrl_compute_only").is_err());
}

// =========================================================================
// Adversarial race-check soundness tests (`E_GPU_DATA_RACE`)
// =========================================================================

fn assert_race_rejected(label: &str, m: &GpuModule) {
    let res = validate_compute_races(m);
    assert!(
        matches!(&res, Err(e) if e.kind == GpuErrorKind::DataRace),
        "{label}: expected E_GPU_DATA_RACE, got {res:?}"
    );
}

#[test]
fn adv_race_check_rejects_colliding_texture_store() {
    let mut m = GpuModule::new("race_tex");
    let tex = m.add_global(GpuGlobalVar {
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
    });
    m.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![GpuStmt::TextureStore {
            texture: GpuExpr::Global(tex),
            coord: GpuExpr::VectorCompose {
                size: slime_gpu::GpuVecSize::Bi,
                scalar: GpuScalar::U32,
                args: vec![GpuExpr::Literal(GpuLiteral::U32(0)), GpuExpr::Literal(GpuLiteral::U32(0))],
            },
            value: GpuExpr::VectorCompose {
                size: slime_gpu::GpuVecSize::Quad,
                scalar: GpuScalar::U32,
                args: vec![lane_x(0), GpuExpr::Literal(GpuLiteral::U32(0)), GpuExpr::Literal(GpuLiteral::U32(0)), GpuExpr::Literal(GpuLiteral::U32(1))],
            },
        }],
    ));
    assert_race_rejected("colliding texture_store(0,0)", &m);
}

#[test]
fn adv_race_check_rejects_colliding_matrix_unit_dst() {
    let mut m = GpuModule::new("race_mma");
    let a = storage_ro(&mut m, "a", 0, GpuType::f32());
    let b = storage_ro(&mut m, "b", 1, GpuType::f32());
    let c = storage_ro(&mut m, "c", 2, GpuType::f32());
    let d = storage_rw(&mut m, "d", 3, GpuType::f32());
    m.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![GpuStmt::MatrixUnitMulAdd {
            dst: GpuPlace::global(d),
            a: GpuPlace::global(a),
            b: GpuPlace::global(b),
            c: GpuPlace::global(c),
            m: 8,
            n: 8,
            k: 8,
        }],
    ));
    assert_race_rejected("colliding MatrixUnitMulAdd dst", &m);
}

#[test]
fn adv_race_check_rejects_gid_times_uniform_zero() {
    let mut m = GpuModule::new("race_gid_mul_u");
    let u = uniform_u32_struct(&mut m, "u", 0);
    let out = storage_rw(&mut m, "out", 1, GpuType::u32());
    let scale = GpuExpr::Field { base: Box::new(GpuExpr::Global(u)), index: 0 };
    m.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(out, bin(GpuBinaryOp::Mul, lane_x(0), scale), lane_x(0))],
    ));
    assert_race_rejected("out[gid.x * u.scale] (u.scale may be 0)", &m);
}

#[test]
fn adv_race_check_rejects_gid_plus_uniform_raw_shift_race() {
    let mut m = GpuModule::new("race_gid_plus_u");
    let u = uniform_u32_struct(&mut m, "u", 0);
    let out = storage_rw(&mut m, "out", 1, GpuType::u32());
    let off = GpuExpr::Field { base: Box::new(GpuExpr::Global(u)), index: 0 };
    m.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![
            GpuStmt::Let {
                id: 1,
                name: "v".into(),
                ty: GpuType::u32(),
                mutable: false,
                init: load_idx(out, bin(GpuBinaryOp::Add, lane_x(0), off)),
            },
            store_idx(out, lane_x(0), GpuExpr::Local(1)),
        ],
    ));
    assert_race_rejected("v = out[gid.x + u.off]; out[gid.x] = v", &m);
}

#[test]
fn adv_race_check_rejects_wid_plus_lid_and_gid_x_plus_gid_y() {
    let mut m1 = GpuModule::new("race_wid_lid");
    let out1 = storage_rw(&mut m1, "out", 0, GpuType::u32());
    m1.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![
            builtin_param("wid", GpuBuiltin::WorkgroupId),
            builtin_param("lid", GpuBuiltin::LocalInvocationId),
        ],
        vec![store_idx(out1, bin(GpuBinaryOp::Add, lane_x(0), lane_x(1)), lane_x(1))],
    ));
    assert_race_rejected("out[wid.x + lid.x]", &m1);

    let mut m2 = GpuModule::new("race_gidx_gidy");
    let out2 = storage_rw(&mut m2, "out", 0, GpuType::u32());
    m2.add_function(compute_fn(
        "k",
        [8, 8, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(out2, bin(GpuBinaryOp::Add, lane_x(0), lane_y(0)), lane_x(0))],
    ));
    assert_race_rejected("out[gid.x + gid.y]", &m2);
}

#[test]
fn adv_race_check_rejects_wg1_const_write_across_workgroups() {
    let mut m = GpuModule::new("race_wg1_const");
    let out = storage_rw(&mut m, "out", 0, GpuType::u32());
    m.add_function(compute_fn(
        "k",
        [1, 1, 1],
        vec![builtin_param("wid", GpuBuiltin::WorkgroupId)],
        vec![store_idx(out, GpuExpr::Literal(GpuLiteral::U32(0)), lane_x(0))],
    ));
    assert_race_rejected("workgroup_size(1,1,1) out[0] = wid.x", &m);
}

#[test]
fn adv_race_check_rejects_distinct_single_lane_guards_without_barrier() {
    let mut m = GpuModule::new("race_two_lanes_wg");
    let tile = wg_array(&mut m, "tile", GpuType::u32(), 64);
    let out = storage_rw(&mut m, "out", 0, GpuType::u32());
    m.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![
            builtin_param("lid", GpuBuiltin::LocalInvocationId),
            builtin_param("gid", GpuBuiltin::GlobalInvocationId),
        ],
        vec![
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Eq, lane_x(0), GpuExpr::Literal(GpuLiteral::U32(0))),
                then_body: vec![store_idx(tile, GpuExpr::Literal(GpuLiteral::U32(0)), GpuExpr::Literal(GpuLiteral::U32(7)))],
                else_body: vec![],
            },
            GpuStmt::If {
                cond: bin(GpuBinaryOp::Eq, lane_x(0), GpuExpr::Literal(GpuLiteral::U32(1))),
                then_body: vec![store_idx(out, lane_x(1), load_idx(tile, GpuExpr::Literal(GpuLiteral::U32(0))))],
                else_body: vec![],
            },
        ],
    ));
    assert_race_rejected("if lid.x==0 { tile[0]=7 } if lid.x==1 { out[gid]=tile[0] }", &m);
}

#[test]
fn adv_race_check_rejects_racy_helper_call() {
    let mut m = GpuModule::new("race_helper");
    let out = storage_rw(&mut m, "out", 0, GpuType::u32());
    let helper = m.add_function(GpuFunction {
        name: "racy_store".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "v".into(),
            ty: GpuType::u32(),
            binding: None,
        }],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: None,
        workgroup_size: None,
        body: vec![store_idx(out, GpuExpr::Literal(GpuLiteral::U32(0)), GpuExpr::Param(0))],
    });
    m.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: helper,
            args: vec![lane_x(0)],
        })],
    ));
    assert_race_rejected("helper fn writing out[0]", &m);
}

#[test]
fn adv_race_check_rejects_storage_waw_overlapping_writes() {
    let mut m = GpuModule::new("race_storage_waw");
    let out = storage_rw(&mut m, "out", 0, GpuType::u32());
    m.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![
            store_idx(out, lane_x(0), GpuExpr::Literal(GpuLiteral::U32(1))),
            store_idx(out, bin(GpuBinaryOp::Add, lane_x(0), GpuExpr::Literal(GpuLiteral::U32(1))), GpuExpr::Literal(GpuLiteral::U32(2))),
        ],
    ));
    assert_race_rejected("out[gid.x]=1; out[gid.x+1]=2", &m);
}

// =========================================================================
// Adversarial GpuExecutionSession / driver contract tests
// =========================================================================

struct RecordingDriver {
    info: GpuDeviceInfo,
    next_fences: BTreeMap<u32, VecDeque<u64>>,
    polled_fences: Vec<u64>,
    waited_fences: Vec<u64>,
    released_ids: Vec<u32>,
    submitted_queues: Vec<QueueId>,
    read_calls: usize,
}

impl RecordingDriver {
    fn new(max_queues: u32, features: GpuFeatureFlags) -> Self {
        let limits = GpuDeviceLimits {
            max_queues,
            ..Default::default()
        };
        Self {
            info: GpuDeviceInfo {
                backend: GpuBackendKind::Metal,
                device_name: "recording-device".into(),
                vendor: "Test".into(),
                vendor_id: 0,
                device_id: 0,
                architecture: "test".into(),
                driver_version: "1.0".into(),
                device_class: GpuDeviceClass::SoftwareCpu,
                limits,
                features,
            },
            next_fences: BTreeMap::new(),
            polled_fences: Vec::new(),
            waited_fences: Vec::new(),
            released_ids: Vec::new(),
            submitted_queues: Vec::new(),
            read_calls: 0,
        }
    }
}

impl GpuBackendDriver for RecordingDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }
    fn alloc_buffer(&mut self, _driver_id: u32, _desc: &BufferDesc) -> Result<(), GpuError> {
        Ok(())
    }
    fn release_buffer(&mut self, driver_id: u32) -> Result<(), GpuError> {
        self.released_ids.push(driver_id);
        Ok(())
    }
    fn write_buffer(&mut self, _driver_id: u32, _offset: u64, _data: &[u8]) -> Result<(), GpuError> {
        Ok(())
    }
    fn read_buffer(&mut self, _driver_id: u32, _offset: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        self.read_calls += 1;
        Ok(vec![0x42; len as usize])
    }
    fn compile_pipeline(
        &mut self,
        pipeline_id: u32,
        entry_name: &str,
        workgroup_size: [u32; 3],
        _shader_bytes: &[u8],
    ) -> Result<CompiledPipelineInfo, GpuError> {
        Ok(CompiledPipelineInfo {
            pipeline_id,
            entry_name: entry_name.into(),
            workgroup_size,
        })
    }
    fn submit_dispatch(
        &mut self,
        queue: QueueId,
        _pipeline_id: u32,
        _mode: DispatchMode,
        _bindings: &[(u32, u64)],
        _wait_fences: &[u64],
        _record_timestamps: bool,
        _async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        self.submitted_queues.push(queue);
        let f = self
            .next_fences
            .get_mut(&queue.0)
            .and_then(VecDeque::pop_front)
            .unwrap_or(999);
        Ok((f, None))
    }
    fn poll_fence(&mut self, fence: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        self.polled_fences.push(fence);
        Ok(AsyncPollStatus::Ready(Some(10)))
    }
    fn wait_fence(&mut self, fence: u64) -> Result<Option<u64>, GpuError> {
        self.waited_fences.push(fence);
        Ok(Some(10))
    }
    fn recover_device(&mut self) -> Result<(), GpuError> {
        Ok(())
    }
}

fn buf_desc(label: &str, bytes: u64) -> BufferDesc {
    BufferDesc {
        label: label.into(),
        byte_size: bytes,
        usage: BufferUsage::STORAGE
            .union(BufferUsage::HOST_WRITE)
            .union(BufferUsage::MAP_READ)
            .union(BufferUsage::COPY_SRC)
            .union(BufferUsage::COPY_DST),
        memory: MemoryKind::Shared,
    }
}

#[test]
fn adv_backend_multi_queue_fence_driver_map_no_collision() {
    let mut drv = RecordingDriver::new(2, GpuFeatureFlags::MULTI_QUEUE.union(GpuFeatureFlags::ASYNC_READBACK));
    drv.next_fences.insert(0, VecDeque::from([100]));
    drv.next_fences.insert(1, VecDeque::from([200]));
    let mut sess = GpuExecutionSession::new(drv, 1024 * 1024, FeatureRequest::default()).unwrap();
    let p = sess.compile_pipeline("k", [64, 1, 1], b"src").unwrap();
    let b0 = sess.create_buffer(buf_desc("b0", 64)).unwrap();
    let b1 = sess.create_buffer(buf_desc("b1", 64)).unwrap();
    let s0 = sess
        .dispatch(QueueId(0), p, DispatchMode::Direct([1, 1, 1]), &[SubmissionBinding {
            buffer: b0, span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)), group: 0, binding: 0, access: slime_gpu::GpuAccessMode::ReadWrite,
        }], &[], false, true)
        .unwrap();
    let s1 = sess
        .dispatch(QueueId(1), p, DispatchMode::Direct([1, 1, 1]), &[SubmissionBinding {
            buffer: b1, span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)), group: 0, binding: 0, access: slime_gpu::GpuAccessMode::ReadWrite,
        }], &[], false, true)
        .unwrap();
    assert_eq!(s0.fence.value, 1);
    assert_eq!(s1.fence.value, 1);
    let t0 = sess.begin_async_readback(s0, b0, ByteSpan::new(0, 16)).unwrap();
    let _ = sess.poll_readback(t0).unwrap();
    // Wait: we can't borrow drv back directly from sess; verify via wait_readback on Q1 vs Q0?
    // Even better: check via a shared Rc<RefCell<...>> wrapper.
    let _ = s1;
}

#[derive(Clone)]
struct SharedDriver(std::rc::Rc<std::cell::RefCell<RecordingDriver>>);

impl GpuBackendDriver for SharedDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        panic!("unused")
    }
    fn alloc_buffer(&mut self, id: u32, d: &BufferDesc) -> Result<(), GpuError> {
        self.0.borrow_mut().alloc_buffer(id, d)
    }
    fn release_buffer(&mut self, id: u32) -> Result<(), GpuError> {
        self.0.borrow_mut().release_buffer(id)
    }
    fn write_buffer(&mut self, id: u32, off: u64, data: &[u8]) -> Result<(), GpuError> {
        self.0.borrow_mut().write_buffer(id, off, data)
    }
    fn read_buffer(&mut self, id: u32, off: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        self.0.borrow_mut().read_buffer(id, off, len)
    }
    fn compile_pipeline(&mut self, pid: u32, entry: &str, wg: [u32; 3], src: &[u8]) -> Result<CompiledPipelineInfo, GpuError> {
        self.0.borrow_mut().compile_pipeline(pid, entry, wg, src)
    }
    fn submit_dispatch(&mut self, q: QueueId, pid: u32, mode: DispatchMode, b: &[(u32, u64)], w: &[u64], ts: bool, a: bool) -> Result<(u64, Option<u64>), GpuError> {
        self.0.borrow_mut().submit_dispatch(q, pid, mode, b, w, ts, a)
    }
    fn poll_fence(&mut self, f: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        self.0.borrow_mut().poll_fence(f)
    }
    fn wait_fence(&mut self, f: u64) -> Result<Option<u64>, GpuError> {
        self.0.borrow_mut().wait_fence(f)
    }
    fn recover_device(&mut self) -> Result<(), GpuError> {
        self.0.borrow_mut().recover_device()
    }
}

struct ObservableDriver {
    info: GpuDeviceInfo,
    log: std::rc::Rc<std::cell::RefCell<RecordingDriver>>,
}

impl GpuBackendDriver for ObservableDriver {
    fn device_info(&self) -> &GpuDeviceInfo { &self.info }
    fn alloc_buffer(&mut self, id: u32, d: &BufferDesc) -> Result<(), GpuError> { self.log.borrow_mut().alloc_buffer(id, d) }
    fn release_buffer(&mut self, id: u32) -> Result<(), GpuError> { self.log.borrow_mut().release_buffer(id) }
    fn write_buffer(&mut self, id: u32, off: u64, data: &[u8]) -> Result<(), GpuError> { self.log.borrow_mut().write_buffer(id, off, data) }
    fn read_buffer(&mut self, id: u32, off: u64, len: u64) -> Result<Vec<u8>, GpuError> { self.log.borrow_mut().read_buffer(id, off, len) }
    fn compile_pipeline(&mut self, pid: u32, entry: &str, wg: [u32; 3], src: &[u8]) -> Result<CompiledPipelineInfo, GpuError> { self.log.borrow_mut().compile_pipeline(pid, entry, wg, src) }
    fn submit_dispatch(&mut self, q: QueueId, pid: u32, mode: DispatchMode, b: &[(u32, u64)], w: &[u64], ts: bool, a: bool) -> Result<(u64, Option<u64>), GpuError> { self.log.borrow_mut().submit_dispatch(q, pid, mode, b, w, ts, a) }
    fn poll_fence(&mut self, f: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> { self.log.borrow_mut().poll_fence(f) }
    fn wait_fence(&mut self, f: u64) -> Result<Option<u64>, GpuError> { self.log.borrow_mut().wait_fence(f) }
    fn recover_device(&mut self) -> Result<(), GpuError> { self.log.borrow_mut().recover_device() }
}

fn obs_driver(max_queues: u32, features: GpuFeatureFlags) -> (ObservableDriver, std::rc::Rc<std::cell::RefCell<RecordingDriver>>) {
    let rec = RecordingDriver::new(max_queues, features);
    let info = rec.info.clone();
    let rc = std::rc::Rc::new(std::cell::RefCell::new(rec));
    (ObservableDriver { info, log: rc.clone() }, rc)
}

#[test]
fn adv_layout_hash_changes_when_storage_elem_type_changes() {
    let mut m1 = GpuModule::new("lh_u32");
    let out1 = storage_rw(&mut m1, "out", 0, GpuType::u32());
    m1.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(out1, lane_x(0), lane_x(0))],
    ));
    let mut m2 = GpuModule::new("lh_u32");
    let out2 = storage_rw(&mut m2, "out", 0, GpuType::f32());
    m2.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(out2, lane_x(0), GpuExpr::Literal(GpuLiteral::F32(1.0)))],
    ));
    let b1 = compile_gpu_module(&m1, &BackendLimits::default(), &CompileOptions::default()).unwrap();
    let b2 = compile_gpu_module(&m2, &BackendLimits::default(), &CompileOptions::default()).unwrap();
    let r1 = validate_bundle_reflection(&b1, None, None).unwrap();
    let r2 = validate_bundle_reflection(&b2, None, None).unwrap();
    assert_ne!(
        r1.layout_hash, r2.layout_hash,
        "layout_hash collided across array<u32> vs array<f32>: {}",
        r1.layout_hash
    );
}

#[test]
fn adv_backend_multi_queue_fence_collision() {
    let _ = SharedDriver;
    let (drv, log) = obs_driver(2, GpuFeatureFlags::MULTI_QUEUE.union(GpuFeatureFlags::ASYNC_READBACK));
    log.borrow_mut().next_fences.insert(0, VecDeque::from([100]));
    log.borrow_mut().next_fences.insert(1, VecDeque::from([200]));
    let mut sess = GpuExecutionSession::new(drv, 1024 * 1024, FeatureRequest::default()).unwrap();
    let p = sess.compile_pipeline("k", [64, 1, 1], b"src").unwrap();
    let b0 = sess.create_buffer(buf_desc("b0", 64)).unwrap();
    let b1 = sess.create_buffer(buf_desc("b1", 64)).unwrap();
    let s0 = sess.dispatch(QueueId(0), p, DispatchMode::Direct([1, 1, 1]), &[SubmissionBinding {
        buffer: b0, span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)), group: 0, binding: 0, access: slime_gpu::GpuAccessMode::ReadWrite,
    }], &[], false, true).unwrap();
    let _s1 = sess.dispatch(QueueId(1), p, DispatchMode::Direct([1, 1, 1]), &[SubmissionBinding {
        buffer: b1, span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)), group: 0, binding: 0, access: slime_gpu::GpuAccessMode::ReadWrite,
    }], &[], false, true).unwrap();

    let t0 = sess.begin_async_readback(s0, b0, ByteSpan::new(0, 16)).unwrap();
    let _ = sess.poll_readback(t0).unwrap();
    assert_eq!(log.borrow().polled_fences, vec![100], "Q0 ticket must poll Q0 driver fence 100, not Q1 fence 200");
}

#[test]
fn adv_backend_deferred_release_calls_driver_free_on_completion() {
    let (drv, log) = obs_driver(1, GpuFeatureFlags::ASYNC_READBACK);
    log.borrow_mut().next_fences.insert(0, VecDeque::from([10]));
    let mut sess = GpuExecutionSession::new(drv, 1024 * 1024, FeatureRequest::default()).unwrap();
    let p = sess.compile_pipeline("k", [64, 1, 1], b"src").unwrap();
    let b0 = sess.create_buffer(buf_desc("b0", 64)).unwrap();
    let s0 = sess.dispatch(QueueId(0), p, DispatchMode::Direct([1, 1, 1]), &[SubmissionBinding {
        buffer: b0, span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)), group: 0, binding: 0, access: slime_gpu::GpuAccessMode::ReadWrite,
    }], &[], false, true).unwrap();
    let t0 = sess.begin_async_readback(s0, b0, ByteSpan::new(0, 16)).unwrap();
    assert!(!sess.release_buffer(b0).unwrap());
    let _ = sess.wait_readback(t0).unwrap();
    assert_eq!(log.borrow().released_ids, vec![1], "driver release_buffer must be called when last consumer retires");
}

#[test]
fn adv_backend_readback_rejects_forged_ticket() {
    let (drv, _log) = obs_driver(1, GpuFeatureFlags::ASYNC_READBACK);
    let mut sess = GpuExecutionSession::new(drv, 1024 * 1024, FeatureRequest::default()).unwrap();
    let p = sess.compile_pipeline("k", [64, 1, 1], b"src").unwrap();
    let b = sess.create_buffer(buf_desc("b", 64)).unwrap();
    let s = sess.dispatch(QueueId(0), p, DispatchMode::Direct([1, 1, 1]), &[SubmissionBinding {
        buffer: b, span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)), group: 0, binding: 0, access: slime_gpu::GpuAccessMode::ReadWrite,
    }], &[], false, true).unwrap();
    let mut forged = sess.begin_async_readback(s, b, ByteSpan::new(0, 4)).unwrap();
    forged.span = ByteSpan::new(0, 64);
    assert!(sess.poll_readback(forged).is_err(), "forged readback ticket span must be rejected");
}

#[test]
fn adv_backend_readback_rejects_device_lost_without_reading_driver() {
    let (drv, log) = obs_driver(1, GpuFeatureFlags::ASYNC_READBACK);
    let mut sess = GpuExecutionSession::new(drv, 1024 * 1024, FeatureRequest::default()).unwrap();
    let p = sess.compile_pipeline("k", [64, 1, 1], b"src").unwrap();
    let b = sess.create_buffer(buf_desc("b", 64)).unwrap();
    let s2 = sess.dispatch(QueueId(0), p, DispatchMode::Direct([1, 1, 1]), &[SubmissionBinding {
        buffer: b, span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)), group: 0, binding: 0, access: slime_gpu::GpuAccessMode::ReadWrite,
    }], &[], false, true).unwrap();
    let t2 = sess.begin_async_readback(s2, b, ByteSpan::new(0, 16)).unwrap();
    sess.mark_device_lost("simulated loss");
    let before_reads = log.borrow().read_calls;
    let res = sess.wait_readback(t2);
    assert!(matches!(&res, Err(e) if e.kind == GpuErrorKind::DeviceLost), "expected DeviceLost, got {res:?}");
    assert_eq!(log.borrow().read_calls, before_reads, "must not read driver buffer after device loss");
}

#[test]
fn adv_backend_single_queue_fallback_remaps_queue_id() {
    let (drv, log) = obs_driver(1, GpuFeatureFlags::NONE);
    let mut sess = GpuExecutionSession::new(drv, 1024 * 1024, FeatureRequest {
        required: GpuFeatureFlags::NONE,
        optional: GpuFeatureFlags::MULTI_QUEUE,
    }).unwrap();
    let p = sess.compile_pipeline("k", [64, 1, 1], b"src").unwrap();
    let b = sess.create_buffer(buf_desc("b", 64)).unwrap();
    let _ = sess.dispatch(QueueId(2), p, DispatchMode::Direct([1, 1, 1]), &[SubmissionBinding {
        buffer: b, span: SubresourceSpan::Bytes(ByteSpan::new(0, 64)), group: 0, binding: 0, access: slime_gpu::GpuAccessMode::ReadWrite,
    }], &[], false, false).unwrap();
    assert_eq!(log.borrow().submitted_queues, vec![QueueId(0)], "SingleQueueFifo fallback must remap queue >= max_queues to QueueId(0)");
}

// =========================================================================
// Adversarial reflection, WGSL subgroups, PTX, f16, and native_rt tests
// =========================================================================

#[test]
fn adv_reflection_to_json_escapes_module_name() {
    let mut m = GpuModule::new("bad\"name");
    let out = storage_rw(&mut m, "out", 0, GpuType::u32());
    m.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(out, lane_x(0), lane_x(0))],
    ));
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default()).unwrap();
    let rec = validate_bundle_reflection(&bundle, None, None).unwrap();
    let json = rec.to_json();
    assert!(!json.contains("\"module\":\"bad\"name\""), "unescaped quote breaks JSON: {json}");
}

#[test]
fn adv_reflection_rejects_comment_only_msl_entry_and_spirv_schema() {
    let mut m = GpuModule::new("refl_chk");
    let out = storage_rw(&mut m, "out", 0, GpuType::u32());
    m.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(out, lane_x(0), lane_x(0))],
    ));
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default()).unwrap();

    // Comment-only MSL entry symbol must be rejected.
    let mut tampered = bundle.clone();
    let entry_name = tampered.manifest.entry_points[0].msl_name.clone();
    tampered.shaders.msl = tampered.shaders.msl.replace(
        &format!("kernel void {entry_name}("),
        &format!("// {entry_name}\nkernel void renamed_other("),
    );
    assert!(
        matches!(validate_bundle_reflection(&tampered, None, None), Err(e) if e.kind == GpuErrorKind::ShaderInvalid),
        "comment-only MSL entry name must fail reflection validation"
    );

    // Non-zero SPIR-V schema word (words[4]) must be rejected.
    let mut bad_spv = bundle.shaders.spirv_words.clone();
    bad_spv[4] = 999;
    let entry_wgsl = bundle.manifest.entry_points[0].shader_name.as_str();
    assert!(
        matches!(validate_spirv_words(&bad_spv, &[entry_wgsl]), Err(e) if e.kind == GpuErrorKind::ShaderInvalid),
        "non-zero SPIR-V schema word must fail validation"
    );
}

#[test]
fn adv_wgsl_enable_subgroups_not_triggered_by_struct_field_name() {
    let mut m = GpuModule::new("fake_sg");
    let sid = m.add_struct(GpuStructDef {
        name: "Params".into(),
        fields: vec![GpuStructField {
            name: "subgroup_size".into(),
            ty: GpuType::u32(),
            binding: None,
        }],
        is_copy: true,
    });
    let u = m.add_global(GpuGlobalVar {
        name: "p".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::Struct(sid),
        source_table: None,
        source_column: None,
    });
    let out = storage_rw(&mut m, "out", 1, GpuType::u32());
    m.add_function(compute_fn(
        "k",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(out, lane_x(0), GpuExpr::Field { base: Box::new(GpuExpr::Global(u)), index: 0 })],
    ));
    let opts = CompileOptions::with_features(GpuFeatureFlags::SUBGROUPS);
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &opts).unwrap();
    assert!(
        !bundle.shaders.wgsl.starts_with("enable subgroups;"),
        "field named `subgroup_size` must not falsely emit `enable subgroups;`:\n{}",
        bundle.shaders.wgsl
    );
}

#[test]
fn adv_ptx_f16_literal_and_invalid_sm_target() {
    let mut m_f16 = GpuModule::new("ptx_f16");
    let fo = storage_rw(&mut m_f16, "fo", 0, GpuType::f16());
    m_f16.add_function(compute_fn(
        "h",
        [32, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(fo, lane_x(0), GpuExpr::Literal(GpuLiteral::F16(0x3c00)))],
    ));
    let ptx_f16 = emit_ptx(&m_f16, "sm_80").unwrap();
    assert!(!ptx_f16.contains("0x3c00"), "PTX f16 literal must use 0Hxxxx syntax, not 0x3c00:\n{ptx_f16}");
    assert!(emit_ptx(&m_f16, "sm_abc").is_err(), "invalid SM target `sm_abc` must be rejected");
}

#[test]
fn adv_ptx_subgroup_collective_and_math_floor_not_stubs() {
    let mut m = GpuModule::new("ptx_check");
    let inp = storage_ro(&mut m, "inp", 0, GpuType::u32());
    let out = storage_rw(&mut m, "out", 1, GpuType::u32());
    m.add_function(compute_fn(
        "sg_add",
        [32, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![
            GpuStmt::SubgroupCollective {
                op: GpuSubgroupOp::Add,
                collective: GpuCollectiveOp::Reduce,
                value: load_idx(inp, lane_x(0)),
                result_local: 1,
            },
            store_idx(out, lane_x(0), GpuExpr::Local(1)),
        ],
    ));
    let ptx = emit_ptx(&m, "sm_80").unwrap();
    assert!(
        !ptx.contains("shfl.sync.idx.b32") || ptx.contains("add."),
        "SubgroupCollective Add Reduce must compute sum, not just broadcast lane 0:\n{ptx}"
    );

    let mut m_math = GpuModule::new("ptx_floor");
    let mo = storage_rw(&mut m_math, "mo", 0, GpuType::f32());
    m_math.add_function(compute_fn(
        "fl",
        [32, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(mo, lane_x(0), GpuExpr::Math {
            func: GpuMathFn::Floor,
            args: vec![GpuExpr::Literal(GpuLiteral::F32(1.7))],
        })],
    ));
    let ptx_fl = emit_ptx(&m_math, "sm_80").unwrap();
    assert!(
        !ptx_fl.contains("// Floor"),
        "PTX Math Floor must emit real cvt.rmi.f32.f32 instruction, not identity mov stub:\n{ptx_fl}"
    );
}

#[test]
fn adv_f16_layout_matches_emitted_shader_stride() {
    let mut m = GpuModule::new("f16_layout");
    let _g = storage_rw(&mut m, "buf", 0, GpuType::f16());
    let tl = compute_type_layout(&m, &GpuType::f16(), LayoutRule::Std430).unwrap();
    let opts = CompileOptions::default();
    m.add_function(compute_fn(
        "k",
        [32, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![store_idx(GpuGlobalId(0), lane_x(0), GpuExpr::Literal(GpuLiteral::F16(0x3c00)))],
    ));
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &opts).unwrap();
    // If Naga emitted `f32` fallback (4 bytes), layout reporting 2 bytes mismatches the buffer stride!
    if bundle.shaders.wgsl.contains("array<f32>") {
        assert_eq!(
            tl.size,
            Some(4),
            "layout.rs reports F16 size {:?} bytes while Naga emitted 4-byte f32 array:\n{}",
            tl.size,
            bundle.shaders.wgsl
        );
    }
}

#[test]
fn adv_native_rt_probe_json_does_not_spoof_features_from_device_name() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("slime_g06_spoof_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake_rt.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    PROBE*)
      printf 'OK {"backend":"metal","device_name":"Fake","vendor":"float64","vendor_id":0,"device_id":0,"architecture":"subgroups","driver_version":"1","device_class":"CPU","max_buffer_bytes":1024,"max_workgroup_storage_bytes":1024,"max_workgroup_x":64,"max_workgroup_y":1,"max_workgroup_z":1,"max_queues":1,"subgroup_size":0,"features":[]}\n'
      ;;
    QUIT*)
      printf 'OK bye\n'
      exit 0
      ;;
  esac
done
"#,
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        let drv = slime_gpu::NativeGpuDriver::spawn(&script).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            drv.device_info().features,
            GpuFeatureFlags::NONE,
            "device_name containing feature strings must not spoof hardware features: {:?}",
            drv.device_info().features
        );
        assert!(!drv.device_info().is_physical_hardware());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn adv_metal_real_execution_tail_guard_and_faults() {
    use std::path::PathBuf;
    use std::process::Command;

    let rt_dir = std::env::temp_dir().join(format!("slime_g06_rev_rt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&rt_dir);
    let build_sh = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-gpu/build.sh");
    let st = Command::new("bash").arg(&build_sh).arg(&rt_dir).status().unwrap();
    assert!(st.success(), "runtime build.sh failed");

    // Non-Apple runtimes on macOS must explicitly refuse with E_GPU_UNSUPPORTED.
    for stub in ["slime_gpu_d3d12", "slime_gpu_vulkan"] {
        let p = rt_dir.join(stub);
        if p.exists() {
            let err = slime_gpu::NativeGpuDriver::spawn(&p).err().expect("stub must fail PROBE");
            assert_eq!(err.kind, GpuErrorKind::Unsupported, "{stub}: expected Unsupported, got {err:?}");
        }
    }

    // Real Apple Metal 4 execution with sentinel tail bytes.
    let mut m = GpuModule::new("rev_metal_tail");
    let inp = storage_ro(&mut m, "inp", 0, GpuType::u32());
    let out = storage_rw(&mut m, "out", 1, GpuType::u32());
    let cnt_g = uniform_u32_struct(&mut m, "cnt", 2);
    m.add_function(compute_fn(
        "tail_scale",
        [64, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![
            GpuStmt::If {
                cond: bin(
                    GpuBinaryOp::Lt,
                    lane_x(0),
                    GpuExpr::Field { base: Box::new(GpuExpr::Global(cnt_g)), index: 0 },
                ),
                then_body: vec![store_idx(
                    out,
                    lane_x(0),
                    bin(
                        GpuBinaryOp::Add,
                        bin(GpuBinaryOp::Mul, load_idx(inp, lane_x(0)), GpuExpr::Literal(GpuLiteral::U32(3))),
                        GpuExpr::Literal(GpuLiteral::U32(7)),
                    ),
                )],
                else_body: vec![],
            },
        ],
    ));
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default()).unwrap();
    let entry_msl = bundle.manifest.entry_points[0].msl_name.clone();

    let drv = slime_gpu::NativeGpuDriver::spawn(&rt_dir.join("slime_gpu_metal")).unwrap();
    assert!(drv.device_info().is_physical_hardware());
    assert!(!drv.device_info().device_name.is_empty());
    let mut sess = GpuExecutionSession::new(drv, 64 * 1024 * 1024, FeatureRequest::default()).unwrap();
    let pipe = sess.compile_pipeline(&entry_msl, [64, 1, 1], bundle.shaders.msl.as_bytes()).unwrap();

    for count in [0u32, 1, 63, 64, 65, 129] {
        let total_elems = count.max(1).div_ceil(64) * 64 + 16;
        let bytes = u64::from(total_elems) * 4;
        let b_in = sess.create_buffer(buf_desc("in", bytes)).unwrap();
        let b_out = sess.create_buffer(buf_desc("out", bytes)).unwrap();
        let b_cnt = sess.create_buffer(BufferDesc {
            label: "cnt".into(),
            byte_size: 16,
            usage: BufferUsage::UNIFORM.union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::Shared,
        }).unwrap();
        let mut in_bytes = vec![0u8; bytes as usize];
        for i in 0..total_elems {
            let v = i.wrapping_mul(11).wrapping_add(5);
            in_bytes[i as usize * 4..i as usize * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        sess.write_buffer(b_in, 0, &in_bytes).unwrap();
        sess.write_buffer(b_out, 0, &vec![0xA5u8; bytes as usize]).unwrap();
        sess.write_buffer(b_cnt, 0, &count.to_le_bytes()).unwrap();

        let groups = count.max(1).div_ceil(64);
        let sub = sess.dispatch(
            QueueId(0),
            pipe,
            DispatchMode::Direct([groups, 1, 1]),
            &[
                SubmissionBinding { buffer: b_in, span: SubresourceSpan::Bytes(ByteSpan::new(0, bytes)), group: 0, binding: 0, access: slime_gpu::GpuAccessMode::Read },
                SubmissionBinding { buffer: b_out, span: SubresourceSpan::Bytes(ByteSpan::new(0, bytes)), group: 0, binding: 1, access: slime_gpu::GpuAccessMode::ReadWrite },
                SubmissionBinding { buffer: b_cnt, span: SubresourceSpan::Bytes(ByteSpan::new(0, 16)), group: 0, binding: 2, access: slime_gpu::GpuAccessMode::Read },
            ],
            &[],
            false,
            true,
        ).unwrap();
        let ticket = sess.begin_async_readback(sub, b_out, ByteSpan::new(0, bytes)).unwrap();
        let out_bytes = sess.wait_readback(ticket).unwrap();
        for i in 0..count {
            let got = u32::from_le_bytes(out_bytes[i as usize * 4..i as usize * 4 + 4].try_into().unwrap());
            let exp = i.wrapping_mul(11).wrapping_add(5).wrapping_mul(3).wrapping_add(7);
            assert_eq!(got, exp, "count={count} lane={i}");
        }
        assert!(
            out_bytes[count as usize * 4..].iter().all(|&b| b == 0xA5),
            "count={count}: sentinel tail bytes corrupted"
        );
        let _ = sess.release_buffer(b_in).unwrap();
        let _ = sess.release_buffer(b_out).unwrap();
        let _ = sess.release_buffer(b_cnt).unwrap();
    }

    // Double free & >30 bindings silent truncation attack on raw Metal runtime.
    let mut raw = slime_gpu::NativeGpuDriver::spawn(&rt_dir.join("slime_gpu_metal")).unwrap();
    let d32 = buf_desc("x", 64);
    raw.alloc_buffer(1, &d32).unwrap();
    raw.release_buffer(1).unwrap();
    assert_eq!(raw.release_buffer(1).unwrap_err().kind, GpuErrorKind::StaleHandle);

    raw.alloc_buffer(2, &d32).unwrap();
    let p_raw = raw.compile_pipeline(1, &entry_msl, [64, 1, 1], bundle.shaders.msl.as_bytes()).unwrap();
    let too_many: Vec<(u32, u64)> = (0..31).map(|_| (2u32, 0u64)).collect();
    let trunc_res = raw.submit_dispatch(QueueId(0), p_raw.pipeline_id, DispatchMode::Direct([1, 1, 1]), &too_many, &[], false, false);
    assert!(trunc_res.is_err(), "Metal runtime silently truncated >30 buffer bindings instead of rejecting");
    let _ = std::fs::remove_dir_all(&rt_dir);
}

#[test]
fn adv_hlsl_i32_cas_must_preserve_i32_type() {
    let mut m = GpuModule::new("i32_cas");
    let a = storage_rw(&mut m, "a", 0, GpuType::atomic_i32());
    let out = storage_rw(&mut m, "out", 1, GpuType::i32());
    m.add_function(compute_fn(
        "k",
        [32, 1, 1],
        vec![builtin_param("gid", GpuBuiltin::GlobalInvocationId)],
        vec![
            GpuStmt::Let {
                id: 1,
                name: "old".into(),
                ty: GpuType::i32(),
                mutable: false,
                init: GpuExpr::Literal(GpuLiteral::I32(0)),
            },
            GpuStmt::Atomic {
                target: GpuPlace::global(a).index(lane_x(0)),
                op: GpuAtomicOp::CompareExchange,
                value: GpuExpr::Literal(GpuLiteral::I32(-5)),
                compare: Some(GpuExpr::Literal(GpuLiteral::I32(-1))),
                result_local: Some(1),
            },
            store_idx(out, lane_x(0), GpuExpr::Local(1)),
        ],
    ));
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("atomic<i32> CompareExchange must compile");
    assert!(
        !bundle.shaders.hlsl.contains("uint _slime_cas_cmp_"),
        "HLSL CAS hardcoded `uint` for atomic<i32>:\n{}",
        bundle.shaders.hlsl
    );
}
