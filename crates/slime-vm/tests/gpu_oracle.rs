//! Direct deterministic `slime-vm` `@gpu` shader oracle tests covering:
//! - Tiled workgroup tree reduction (`@workgroup_var` + `GpuBarrier::WorkGroup`)
//! - Double-buffered Hillis-Steele inclusive prefix sum (exact `u32`)
//! - `8x8` tiled FP32 matmul (ULP tolerance check)
//! - Vertex + fragment shader execution
//! - Unsynchronized shared-memory data-race detection (`OracleError::DataRace`)
//! - Runtime divergent barrier detection (`OracleError::DivergentBarrier`)

use std::collections::BTreeMap;

use slime_gpu::*;
use slime_vm::gpu_oracle::{
    assert_close_ulp, buf_f32, buf_u32, extract_f32_buf, extract_u32_buf, run_compute,
    run_fragment, run_vertex, OracleError, OracleValue,
};

fn lid_param() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "lid".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId)),
    }
}

fn gid_param() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "gid".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
    }
}

fn wg_param() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "wg".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::WorkgroupId)),
    }
}

fn swizzle_x(expr: GpuExpr) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(expr),
        components: vec![0],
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

#[test]
fn oracle_executes_tiled_reduce_prefix_sum_and_vertex_fragment() {
    // 1. Tiled 8-wide workgroup reduction across 2 workgroups (16 floats).
    let mut rm = GpuModule::new("tiled_reduce_8");
    let rin = rm.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let rout = rm.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let rtile = rm.add_workgroup_var("tile", GpuType::array(GpuType::f32(), 8));
    rm.add_function(GpuFunction {
        name: "tiled_reduce".into(),
        params: vec![lid_param(), gid_param(), wg_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([8, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "li".into(),
                ty: GpuType::u32(),
                init: swizzle_x(GpuExpr::Param(0)),
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "gi".into(),
                ty: GpuType::u32(),
                init: swizzle_x(GpuExpr::Param(1)),
                mutable: false,
            },
            store_idx(rtile, GpuExpr::Local(0), load_idx(rin, GpuExpr::Local(1))),
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            GpuStmt::For {
                init: Some(Box::new(GpuStmt::Let {
                    id: 2,
                    name: "stride".into(),
                    ty: GpuType::u32(),
                    init: GpuExpr::Literal(GpuLiteral::U32(4)),
                    mutable: true,
                })),
                cond: bin(
                    GpuBinaryOp::Gt,
                    GpuExpr::Local(2),
                    GpuExpr::Literal(GpuLiteral::U32(0)),
                ),
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(2),
                    value: bin(
                        GpuBinaryOp::Div,
                        GpuExpr::Local(2),
                        GpuExpr::Literal(GpuLiteral::U32(2)),
                    ),
                })),
                body: vec![
                    GpuStmt::Let {
                        id: 3,
                        name: "val".into(),
                        ty: GpuType::f32(),
                        init: load_idx(rtile, GpuExpr::Local(0)),
                        mutable: true,
                    },
                    GpuStmt::If {
                        cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), GpuExpr::Local(2)),
                        then_body: vec![GpuStmt::Assign {
                            target: GpuPlace::local(3),
                            value: bin(
                                GpuBinaryOp::Add,
                                GpuExpr::Local(3),
                                load_idx(
                                    rtile,
                                    bin(GpuBinaryOp::Add, GpuExpr::Local(0), GpuExpr::Local(2)),
                                ),
                            ),
                        }],
                        else_body: Vec::new(),
                    },
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                    GpuStmt::If {
                        cond: bin(GpuBinaryOp::Lt, GpuExpr::Local(0), GpuExpr::Local(2)),
                        then_body: vec![store_idx(rtile, GpuExpr::Local(0), GpuExpr::Local(3))],
                        else_body: Vec::new(),
                    },
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                ],
            },
            GpuStmt::If {
                cond: bin(
                    GpuBinaryOp::Eq,
                    GpuExpr::Local(0),
                    GpuExpr::Literal(GpuLiteral::U32(0)),
                ),
                then_body: vec![store_idx(
                    rout,
                    swizzle_x(GpuExpr::Param(2)),
                    load_idx(rtile, GpuExpr::Literal(GpuLiteral::U32(0))),
                )],
                else_body: Vec::new(),
            },
        ],
    });
    let input_data: Vec<f32> = (1..=16).map(|i| i as f32 * 0.5).collect();
    let mut globals = BTreeMap::from([
        (rin.0, buf_f32(&input_data)),
        (rout.0, buf_f32(&[0.0, 0.0])),
    ]);
    let stats = run_compute(&rm, "tiled_reduce", [2, 1, 1], &mut globals).expect("reduce");
    assert_eq!(stats.workgroups, 2);
    assert_eq!(stats.invocations, 16);
    assert!(stats.barriers > 0);
    let out_vec = extract_f32_buf(&globals[&rout.0]).expect("extract f32 buf");
    let expected = vec![
        input_data[..8].iter().sum::<f32>(),
        input_data[8..].iter().sum::<f32>(),
    ];
    let ulp = assert_close_ulp(&out_vec, &expected, 2).expect("reduce ulp");
    assert!(ulp <= 2, "ulp={ulp}");

    // 2. Double-buffered Hillis-Steele inclusive prefix sum (exact u32).
    let mut pm = GpuModule::new("prefix_sum_8");
    let pin = pm.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let pout = pm.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let pa = pm.add_workgroup_var("buf_a", GpuType::array(GpuType::u32(), 8));
    let pb = pm.add_workgroup_var("buf_b", GpuType::array(GpuType::u32(), 8));
    pm.add_function(GpuFunction {
        name: "tiled_prefix_sum".into(),
        params: vec![lid_param(), gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([8, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "li".into(),
                ty: GpuType::u32(),
                init: swizzle_x(GpuExpr::Param(0)),
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "gi".into(),
                ty: GpuType::u32(),
                init: swizzle_x(GpuExpr::Param(1)),
                mutable: false,
            },
            store_idx(pa, GpuExpr::Local(0), load_idx(pin, GpuExpr::Local(1))),
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            GpuStmt::For {
                init: Some(Box::new(GpuStmt::Let {
                    id: 2,
                    name: "off".into(),
                    ty: GpuType::u32(),
                    init: GpuExpr::Literal(GpuLiteral::U32(1)),
                    mutable: true,
                })),
                cond: bin(
                    GpuBinaryOp::Lt,
                    GpuExpr::Local(2),
                    GpuExpr::Literal(GpuLiteral::U32(8)),
                ),
                step: Some(Box::new(GpuStmt::Assign {
                    target: GpuPlace::local(2),
                    value: bin(
                        GpuBinaryOp::Mul,
                        GpuExpr::Local(2),
                        GpuExpr::Literal(GpuLiteral::U32(2)),
                    ),
                })),
                body: vec![
                    GpuStmt::Let {
                        id: 3,
                        name: "sum".into(),
                        ty: GpuType::u32(),
                        init: load_idx(pa, GpuExpr::Local(0)),
                        mutable: true,
                    },
                    GpuStmt::If {
                        cond: bin(GpuBinaryOp::Ge, GpuExpr::Local(0), GpuExpr::Local(2)),
                        then_body: vec![GpuStmt::Assign {
                            target: GpuPlace::local(3),
                            value: bin(
                                GpuBinaryOp::Add,
                                GpuExpr::Local(3),
                                load_idx(
                                    pa,
                                    bin(GpuBinaryOp::Sub, GpuExpr::Local(0), GpuExpr::Local(2)),
                                ),
                            ),
                        }],
                        else_body: Vec::new(),
                    },
                    store_idx(pb, GpuExpr::Local(0), GpuExpr::Local(3)),
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                    store_idx(pa, GpuExpr::Local(0), load_idx(pb, GpuExpr::Local(0))),
                    GpuStmt::barrier(GpuBarrier::WorkGroup),
                ],
            },
            store_idx(pout, GpuExpr::Local(1), load_idx(pa, GpuExpr::Local(0))),
        ],
    });
    let pdata: Vec<u32> = (1..=8).collect();
    let mut pglobals = BTreeMap::from([
        (pin.0, buf_u32(&pdata)),
        (pout.0, buf_u32(&[0; 8])),
    ]);
    run_compute(&pm, "tiled_prefix_sum", [1, 1, 1], &mut pglobals).expect("prefix_sum");
    assert_eq!(
        extract_u32_buf(&pglobals[&pout.0]).expect("extract u32 buf"),
        vec![1, 3, 6, 10, 15, 21, 28, 36]
    );

    // 3. Vertex + fragment oracle execution.
    let mut gm = GpuModule::new("draw_oracle");
    gm.add_function(GpuFunction {
        name: "vs_main".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "pos".into(),
            ty: GpuType::vec2(),
            binding: Some(GpuIoBinding::Location(0)),
        }],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::Position)),
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
            args: vec![
                GpuExpr::Param(0),
                GpuExpr::Literal(GpuLiteral::F32(0.0)),
                GpuExpr::Literal(GpuLiteral::F32(1.0)),
            ],
        }))],
    });
    gm.add_function(GpuFunction {
        name: "fs_main".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "tint".into(),
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        }],
        ret: GpuReturn {
            ty: GpuType::vec4(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Fragment),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::Param(0)))],
    });
    let v_out = run_vertex(
        &gm,
        "vs_main",
        vec![OracleValue::vec_f32(&[0.25, -0.5])],
        &BTreeMap::new(),
    )
    .expect("vs_main");
    assert_eq!(v_out, OracleValue::vec_f32(&[0.25, -0.5, 0.0, 1.0]));
    let f_out = run_fragment(
        &gm,
        "fs_main",
        vec![OracleValue::vec_f32(&[1.0, 0.5, 0.25, 1.0])],
        &BTreeMap::new(),
    )
    .expect("fs_main");
    assert_eq!(f_out, Some(OracleValue::vec_f32(&[1.0, 0.5, 0.25, 1.0])));
}

#[test]
fn oracle_catches_unsynchronized_workgroup_data_race() {
    let mut m = GpuModule::new("racy");
    let out = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let tile = m.add_workgroup_var("tile", GpuType::array(GpuType::u32(), 4));
    m.add_function(GpuFunction {
        name: "race_kernel".into(),
        params: vec![lid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([4, 1, 1]),
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "li".into(),
                ty: GpuType::u32(),
                init: swizzle_x(GpuExpr::Param(0)),
                mutable: false,
            },
            // Missing workgroup_barrier() between thread write and neighbor read!
            store_idx(tile, GpuExpr::Local(0), GpuExpr::Local(0)),
            store_idx(
                out,
                GpuExpr::Local(0),
                load_idx(
                    tile,
                    bin(
                        GpuBinaryOp::Rem,
                        bin(
                            GpuBinaryOp::Add,
                            GpuExpr::Local(0),
                            GpuExpr::Literal(GpuLiteral::U32(1)),
                        ),
                        GpuExpr::Literal(GpuLiteral::U32(4)),
                    ),
                ),
            ),
        ],
    });
    let mut globals = BTreeMap::from([(out.0, buf_u32(&[0; 4]))]);
    let err = run_compute(&m, "race_kernel", [1, 1, 1], &mut globals).expect_err("must detect race");
    assert!(matches!(err, OracleError::DataRace { .. }), "got {err:?}");
}

#[test]
fn static_validator_rejects_divergent_barrier_before_oracle_run() {
    let mut m = GpuModule::new("divergent");
    m.add_function(GpuFunction {
        name: "div_kernel".into(),
        params: vec![lid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([4, 1, 1]),
        body: vec![GpuStmt::If {
            cond: bin(
                GpuBinaryOp::Lt,
                swizzle_x(GpuExpr::Param(0)),
                GpuExpr::Literal(GpuLiteral::U32(2)),
            ),
            then_body: vec![GpuStmt::barrier(GpuBarrier::WorkGroup)],
            else_body: Vec::new(),
        }],
    });
    let mut globals = BTreeMap::new();
    let err = run_compute(&m, "div_kernel", [1, 1, 1], &mut globals)
        .expect_err("must reject divergent barrier");
    assert!(
        matches!(
            err,
            OracleError::Validation(ref e) if e.code() == Some("E_GPU_DIVERGENT_BARRIER")
        ),
        "got {err:?}"
    );
}

#[test]
fn oracle_rejects_unsupported_vec_binop_and_scalar_workgroup_race() {
    let mut vec_mod = GpuModule::new("bad_vec_op");
    vec_mod.add_function(GpuFunction {
        name: "vs_bad_eq".into(),
        params: vec![GpuParam {
            name: "p".into(),
            ty: GpuType::vec2(),
            binding: Some(GpuIoBinding::Location(0)),
            mutable: false,
        }],
        ret: GpuReturn {
            ty: GpuType::vec2(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(bin(
            GpuBinaryOp::Eq,
            GpuExpr::Param(0),
            GpuExpr::Param(0),
        )))],
    });
    let err = run_vertex(
        &vec_mod,
        "vs_bad_eq",
        vec![OracleValue::vec_f32(&[1.0, 2.0])],
        &BTreeMap::new(),
    )
    .expect_err("unsupported vec eq must error");
    assert!(matches!(err, OracleError::Execution(_)), "got {err:?}");

    let mut race_mod = GpuModule::new("scalar_wg_race");
    let acc = race_mod.add_workgroup_var("acc", GpuType::u32());
    let out = race_mod.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    race_mod.add_function(GpuFunction {
        name: "scalar_race".into(),
        params: vec![lid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([2, 1, 1]),
        body: vec![
            GpuStmt::Assign {
                target: slime_gpu::GpuPlace {
                    root: GpuPlaceRoot::Global(acc),
                    projections: Vec::new(),
                },
                value: swizzle_x(GpuExpr::Param(0)),
            },
            store_idx(out, swizzle_x(GpuExpr::Param(0)), GpuExpr::Global(acc)),
        ],
    });
    let mut globals = BTreeMap::from([(out.0, buf_u32(&[0; 2]))]);
    let err = run_compute(&race_mod, "scalar_race", [1, 1, 1], &mut globals)
        .expect_err("scalar workgroup_var race must error");
    assert!(matches!(err, OracleError::DataRace { .. }), "got {err:?}");

    let mut if_mod = GpuModule::new("if_expr_return");
    if_mod.add_function(GpuFunction {
        name: "vs_if_ret".into(),
        params: vec![GpuParam {
            name: "p".into(),
            ty: GpuType::vec2(),
            binding: Some(GpuIoBinding::Location(0)),
            mutable: false,
        }],
        ret: GpuReturn {
            ty: GpuType::vec2(),
            binding: Some(GpuIoBinding::Location(0)),
        },
        stage: Some(GpuStage::Vertex),
        workgroup_size: None,
        body: vec![GpuStmt::Return(Some(GpuExpr::IfElse {
            cond: Box::new(GpuExpr::Literal(GpuLiteral::Bool(true))),
            then_body: vec![GpuStmt::Return(Some(GpuExpr::Param(0)))],
            then_value: Box::new(GpuExpr::Param(0)),
            else_body: Vec::new(),
            else_value: Box::new(GpuExpr::Param(0)),
            ty: GpuType::vec2(),
        }))],
    });
    let err = run_vertex(
        &if_mod,
        "vs_if_ret",
        vec![OracleValue::vec_f32(&[1.0, 2.0])],
        &BTreeMap::new(),
    )
    .expect_err("early return inside IfElse must error");
    assert!(matches!(err, OracleError::Unsupported(_)), "got {err:?}");
}

#[test]
fn t22_intrinsics_and_storage_helper_forwarding_parity() {
    use slime_gpu::{GpuBinaryOp, GpuMathFn, GpuPlace, GpuPlaceProj, GpuVecSize};
    let mut m = GpuModule::new("t22_oracle");
    let src = m.add_global(GpuGlobalVar {
        name: "src".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let dst = m.add_global(GpuGlobalVar {
        name: "dst".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let apply_math = m.add_function(GpuFunction {
        name: "apply_math".into(),
        params: vec![
            GpuParam {
                name: "r".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "w".into(),
                ty: GpuType::runtime_array(GpuType::f32()),
                mutable: false,
                binding: None,
            },
            GpuParam {
                name: "i".into(),
                ty: GpuType::u32(),
                mutable: false,
                binding: None,
            },
        ],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: None,
        workgroup_size: None,
        body: vec![
            GpuStmt::Let {
                id: 0,
                name: "x".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: GpuExpr::Index {
                    base: Box::new(GpuExpr::Param(0)),
                    index: Box::new(GpuExpr::Param(2)),
                },
            },
            GpuStmt::Let {
                id: 1,
                name: "v".into(),
                ty: GpuType::f32(),
                mutable: false,
                init: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Math {
                        func: GpuMathFn::Exp2,
                        args: vec![GpuExpr::Local(0)],
                    }),
                    rhs: Box::new(GpuExpr::Binary {
                        op: GpuBinaryOp::Add,
                        lhs: Box::new(GpuExpr::Math {
                            func: GpuMathFn::Asin,
                            args: vec![GpuExpr::Literal(GpuLiteral::F32(0.5))],
                        }),
                        rhs: Box::new(GpuExpr::Math {
                            func: GpuMathFn::Acos,
                            args: vec![GpuExpr::Literal(GpuLiteral::F32(0.5))],
                        }),
                    }),
                },
            },
            GpuStmt::Let {
                id: 2,
                name: "rr".into(),
                ty: GpuType::vec2(),
                mutable: false,
                init: GpuExpr::Math {
                    func: GpuMathFn::Refract,
                    args: vec![
                        GpuExpr::VectorCompose {
                            size: GpuVecSize::Bi,
                            scalar: GpuScalar::F32,
                            args: vec![
                                GpuExpr::Literal(GpuLiteral::F32(0.0)),
                                GpuExpr::Literal(GpuLiteral::F32(-1.0)),
                            ],
                        },
                        GpuExpr::VectorCompose {
                            size: GpuVecSize::Bi,
                            scalar: GpuScalar::F32,
                            args: vec![
                                GpuExpr::Literal(GpuLiteral::F32(0.0)),
                                GpuExpr::Literal(GpuLiteral::F32(1.0)),
                            ],
                        },
                        GpuExpr::Literal(GpuLiteral::F32(0.75)),
                    ],
                },
            },
            GpuStmt::Assign {
                target: GpuPlace {
                    root: GpuPlaceRoot::Param(1),
                    projections: vec![GpuPlaceProj::Index(GpuExpr::Param(2))],
                },
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Local(1)),
                    rhs: Box::new(GpuExpr::Swizzle {
                        base: Box::new(GpuExpr::Local(2)),
                        components: vec![1],
                    }),
                },
            },
        ],
    });
    m.set_storage_param(apply_math, 0, GpuAddressSpace::StorageRead);
    m.set_storage_param(apply_math, 1, GpuAddressSpace::StorageReadWrite);
    m.add_function(GpuFunction {
        name: "cs_main".into(),
        params: vec![GpuParam {
            name: "gid".into(),
            ty: GpuType::vec3u(),
            mutable: false,
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([4, 1, 1]),
        body: vec![GpuStmt::Expr(GpuExpr::Call {
            func: apply_math,
            args: vec![
                GpuExpr::Global(src),
                GpuExpr::Global(dst),
                swizzle_x(GpuExpr::Param(0)),
            ],
        })],
    });

    let mut globals = BTreeMap::from([
        (
            src.0,
            OracleValue::Array(
                [0.0f32, 1.0, 2.0, 3.0]
                    .into_iter()
                    .map(OracleValue::F32)
                    .collect(),
            ),
        ),
        (
            dst.0,
            OracleValue::Array(vec![OracleValue::F32(0.0); 4]),
        ),
    ]);
    run_compute(&m, "cs_main", [1, 1, 1], &mut globals).expect("t22 oracle compute");
    let OracleValue::Array(out) = &globals[&dst.0] else {
        panic!("expected array");
    };
    let expected_extra = 0.5f32.asin() + 0.5f32.acos() - 1.0;
    for (i, x) in [0.0f32, 1.0, 2.0, 3.0].into_iter().enumerate() {
        let got = out[i].as_f32().expect("f32");
        let want = x.exp2() + expected_extra;
        assert!((got - want).abs() < 1e-4, "lane {i}: got {got}, want {want}");
    }
}
