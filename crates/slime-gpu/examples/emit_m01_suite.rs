//! Emit M01 exactness test shaders and 30 real Slime-compiled compute kernels
//! in `exact_portable`, `exact_chip_native_guarded`, and `within_ulps` (raw fast) modes
//! for execution by `runtime/tests/gpu/{exhaustive_metal,exhaustive_vulkan,exhaustive_webgpu}`.

use std::env;
use std::fs;
use std::path::Path;

use slime_gpu::exact::{ChipExactnessProfile, ExactnessOp, OpStrategy, ProofScope};
use slime_gpu::{
    compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuBinaryOp, GpuBuiltin,
    GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuMathFn, GpuModule, GpuParam,
    GpuPlace, GpuReturn, GpuStage, GpuStmt, GpuType, GpuVecSize,
};

fn gid_param() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "gid".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
    }
}

fn swizzle_x(expr: GpuExpr) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(expr),
        components: vec![0],
    }
}

fn load_idx(global: slime_gpu::GpuGlobalId, idx: GpuExpr) -> GpuExpr {
    GpuExpr::Index {
        base: Box::new(GpuExpr::Global(global)),
        index: Box::new(idx),
    }
}

fn store_idx(global: slime_gpu::GpuGlobalId, idx: GpuExpr, value: GpuExpr) -> GpuStmt {
    GpuStmt::Assign {
        target: GpuPlace::global(global).index(idx),
        value,
    }
}

fn f32_global(m: &mut GpuModule, name: &str, binding: u32, rw: bool) -> slime_gpu::GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space: if rw {
            GpuAddressSpace::StorageReadWrite
        } else {
            GpuAddressSpace::StorageRead
        },
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    })
}

fn u32_global(m: &mut GpuModule, name: &str, binding: u32, rw: bool) -> slime_gpu::GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space: if rw {
            GpuAddressSpace::StorageReadWrite
        } else {
            GpuAddressSpace::StorageRead
        },
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    })
}

fn vec_global(
    m: &mut GpuModule,
    name: &str,
    binding: u32,
    size: GpuVecSize,
    rw: bool,
) -> slime_gpu::GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space: if rw {
            GpuAddressSpace::StorageReadWrite
        } else {
            GpuAddressSpace::StorageRead
        },
        ty: GpuType::runtime_array(GpuType::Vector {
            size,
            scalar: slime_gpu::GpuScalar::F32,
        }),
        source_table: None,
        source_column: None,
    })
}

fn make_compute(name: &str, build_body: impl FnOnce(&mut GpuModule, GpuExpr) -> Vec<GpuStmt>) -> GpuModule {
    let mut m = GpuModule::new(name);
    let i = swizzle_x(GpuExpr::Param(0));
    let body = build_body(&mut m, i);
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body,
    });
    m
}

fn metal_guarded_native_profile() -> ChipExactnessProfile {
    let mut profile = ChipExactnessProfile::portable_exact();
    profile.math_mode = "safe".into();
    profile.backend = slime_gpu::GpuBackendKind::Metal;
    for (op, strat) in &mut profile.strategies {
        if matches!(*op, ExactnessOp::Div | ExactnessOp::Sqrt | ExactnessOp::Fma) {
            *strat = OpStrategy::ChipNative {
                subnormal_guarded: true,
                proof_sha256: "pending_startup_probe".into(),
            };
        }
    }
    let _ = ProofScope::NormalFinite;
    profile
}

fn emit_variant(out_dir: &Path, name: &str, mode: &str, module: &GpuModule, opts: &CompileOptions) {
    let bundle = compile_gpu_module(module, &BackendLimits::default(), opts)
        .unwrap_or_else(|e| panic!("compile {name} ({mode}) failed: {e}"));
    let stem = format!("{name}__{mode}");
    fs::write(out_dir.join(format!("{stem}.wgsl")), &bundle.shaders.wgsl).expect("write wgsl");
    fs::write(out_dir.join(format!("{stem}.msl")), &bundle.shaders.msl).expect("write msl");
    fs::write(out_dir.join(format!("{stem}.hlsl")), &bundle.shaders.hlsl).expect("write hlsl");
    fs::write(out_dir.join(format!("{stem}.spv")), bundle.shaders.spirv_bytes()).expect("write spv");
}

fn build_unary_math_op(name: &str, func: GpuMathFn) -> GpuModule {
    make_compute(name, |m, i| {
        let a = f32_global(m, "a", 0, false);
        let out = f32_global(m, "out", 1, true);
        vec![store_idx(
            out,
            i.clone(),
            GpuExpr::Math {
                func,
                args: vec![load_idx(a, i)],
            },
        )]
    })
}

fn build_binary_math_op(name: &str, func: GpuMathFn) -> GpuModule {
    make_compute(name, |m, i| {
        let a = f32_global(m, "a", 0, false);
        let b = f32_global(m, "b", 1, false);
        let out = f32_global(m, "out", 2, true);
        vec![store_idx(
            out,
            i.clone(),
            GpuExpr::Math {
                func,
                args: vec![load_idx(a, i.clone()), load_idx(b, i)],
            },
        )]
    })
}

fn build_binop(name: &str, op: GpuBinaryOp) -> GpuModule {
    make_compute(name, |m, i| {
        let a = f32_global(m, "a", 0, false);
        let b = f32_global(m, "b", 1, false);
        let out = f32_global(m, "out", 2, true);
        vec![store_idx(
            out,
            i.clone(),
            GpuExpr::Binary {
                op,
                lhs: Box::new(load_idx(a, i.clone())),
                rhs: Box::new(load_idx(b, i)),
            },
        )]
    })
}

fn build_30_kernels() -> Vec<(&'static str, GpuModule)> {
    let lit = |v: f32| GpuExpr::Literal(GpuLiteral::F32(v));
    let bin = |op, l, r| GpuExpr::Binary {
        op,
        lhs: Box::new(l),
        rhs: Box::new(r),
    };
    let math = |func, args| GpuExpr::Math { func, args };

    vec![
        ("k01_add", build_binop("k01_add", GpuBinaryOp::Add)),
        ("k02_sub", build_binop("k02_sub", GpuBinaryOp::Sub)),
        ("k03_mul", build_binop("k03_mul", GpuBinaryOp::Mul)),
        ("k04_div", build_binop("k04_div", GpuBinaryOp::Div)),
        ("k05_sqrt", build_unary_math_op("k05_sqrt", GpuMathFn::Sqrt)),
        (
            "k06_fma",
            make_compute("k06_fma", |m, i| {
                let a = f32_global(m, "a", 0, false);
                let b = f32_global(m, "b", 1, false);
                let c = f32_global(m, "c", 2, false);
                let out = f32_global(m, "out", 3, true);
                vec![store_idx(
                    out,
                    i.clone(),
                    math(
                        GpuMathFn::Fma,
                        vec![load_idx(a, i.clone()), load_idx(b, i.clone()), load_idx(c, i)],
                    ),
                )]
            }),
        ),
        (
            "k07_lt",
            make_compute("k07_lt", |m, i| {
                let a = f32_global(m, "a", 0, false);
                let b = f32_global(m, "b", 1, false);
                let out = u32_global(m, "out", 2, true);
                let cmp = bin(GpuBinaryOp::Lt, load_idx(a, i.clone()), load_idx(b, i.clone()));
                vec![store_idx(
                    out,
                    i,
                    GpuExpr::Select {
                        cond: Box::new(cmp),
                        then_val: Box::new(GpuExpr::Literal(GpuLiteral::U32(1))),
                        else_val: Box::new(GpuExpr::Literal(GpuLiteral::U32(0))),
                    },
                )]
            }),
        ),
        (
            "k08_affine_fma",
            make_compute("k08_affine_fma", |m, i| {
                let a = f32_global(m, "a", 0, false);
                let b = f32_global(m, "b", 1, false);
                let out = f32_global(m, "out", 2, true);
                let x = load_idx(a, i.clone());
                let y = load_idx(b, i.clone());
                let v = bin(GpuBinaryOp::Add, bin(GpuBinaryOp::Mul, x, lit(1.25)), bin(GpuBinaryOp::Sub, y, lit(0.5)));
                vec![store_idx(out, i, v)]
            }),
        ),
        (
            "k09_ratio_clamp",
            make_compute("k09_ratio_clamp", |m, i| {
                let a = f32_global(m, "a", 0, false);
                let b = f32_global(m, "b", 1, false);
                let out = f32_global(m, "out", 2, true);
                let q = bin(GpuBinaryOp::Div, load_idx(a, i.clone()), math(GpuMathFn::Max, vec![load_idx(b, i.clone()), lit(0.01)]));
                vec![store_idx(out, i, math(GpuMathFn::Clamp, vec![q, lit(-10.0), lit(10.0)]))]
            }),
        ),
        (
            "k10_poly4",
            make_compute("k10_poly4", |m, i| {
                let a = f32_global(m, "a", 0, false);
                let out = f32_global(m, "out", 1, true);
                let x = load_idx(a, i.clone());
                let p = bin(
                    GpuBinaryOp::Add,
                    lit(1.0),
                    bin(
                        GpuBinaryOp::Mul,
                        x.clone(),
                        bin(
                            GpuBinaryOp::Add,
                            lit(0.5),
                            bin(GpuBinaryOp::Mul, x.clone(), bin(GpuBinaryOp::Add, lit(0.25), bin(GpuBinaryOp::Mul, x, lit(0.125)))),
                        ),
                    ),
                );
                vec![store_idx(out, i, p)]
            }),
        ),
        (
            "k11_kinematics",
            make_compute("k11_kinematics", |m, i| {
                let a = f32_global(m, "a", 0, false);
                let b = f32_global(m, "b", 1, false);
                let out = f32_global(m, "out", 2, true);
                let p = load_idx(a, i.clone());
                let v = load_idx(b, i.clone());
                let next_p = bin(GpuBinaryOp::Add, p, bin(GpuBinaryOp::Mul, v, lit(0.016_666_668)));
                vec![store_idx(out, i, next_p)]
            }),
        ),
        (
            "k12_dot3_sqrt",
            make_compute("k12_dot3_sqrt", |m, i| {
                let a = vec_global(m, "a", 0, GpuVecSize::Tri, false);
                let out = f32_global(m, "out", 1, true);
                let v = load_idx(a, i.clone());
                let d = math(GpuMathFn::Dot, vec![v.clone(), v]);
                vec![store_idx(out, i, math(GpuMathFn::Sqrt, vec![d]))]
            }),
        ),
        (
            "k13_normalize3",
            make_compute("k13_normalize3", |m, i| {
                let a = vec_global(m, "a", 0, GpuVecSize::Tri, false);
                let out = vec_global(m, "out", 1, GpuVecSize::Tri, true);
                vec![store_idx(out, i.clone(), math(GpuMathFn::Normalize, vec![load_idx(a, i)]))]
            }),
        ),
        (
            "k14_lerp",
            make_compute("k14_lerp", |m, i| {
                let a = f32_global(m, "a", 0, false);
                let b = f32_global(m, "b", 1, false);
                let out = f32_global(m, "out", 2, true);
                let av = load_idx(a, i.clone());
                let bv = load_idx(b, i.clone());
                let r = bin(GpuBinaryOp::Add, av.clone(), bin(GpuBinaryOp::Mul, bin(GpuBinaryOp::Sub, bv, av), lit(0.375)));
                vec![store_idx(out, i, r)]
            }),
        ),
        (
            "k15_smoothstep",
            make_compute("k15_smoothstep", |m, i| {
                let a = f32_global(m, "a", 0, false);
                let out = f32_global(m, "out", 1, true);
                let x = load_idx(a, i.clone());
                let t_expr = math(GpuMathFn::Clamp, vec![bin(GpuBinaryOp::Div, x, lit(10.0)), lit(0.0), lit(1.0)]);
                let t = GpuExpr::Local(0);
                let s = bin(GpuBinaryOp::Mul, bin(GpuBinaryOp::Mul, t.clone(), t.clone()), bin(GpuBinaryOp::Sub, lit(3.0), bin(GpuBinaryOp::Mul, lit(2.0), t)));
                vec![
                    GpuStmt::Let {
                        id: 0,
                        name: "t".into(),
                        ty: GpuType::f32(),
                        init: t_expr,
                        mutable: false,
                    },
                    store_idx(out, i, s),
                ]
            }),
        ),
        (
            "k16_quadratic_disc",
            make_compute("k16_quadratic_disc", |m, i| {
                let a = f32_global(m, "a", 0, false);
                let b = f32_global(m, "b", 1, false);
                let out = f32_global(m, "out", 2, true);
                let x = GpuExpr::Local(0);
                let y = load_idx(b, i.clone());
                let disc = math(GpuMathFn::Max, vec![bin(GpuBinaryOp::Sub, bin(GpuBinaryOp::Mul, x.clone(), x), bin(GpuBinaryOp::Mul, lit(4.0), y)), lit(0.0)]);
                vec![
                    GpuStmt::Let {
                        id: 0,
                        name: "x".into(),
                        ty: GpuType::f32(),
                        init: load_idx(a, i.clone()),
                        mutable: false,
                    },
                    store_idx(out, i, math(GpuMathFn::Sqrt, vec![disc])),
                ]
            }),
        ),
        (
            "k17_sphere_sdf",
            make_compute("k17_sphere_sdf", |m, i| {
                let a = vec_global(m, "a", 0, GpuVecSize::Tri, false);
                let out = f32_global(m, "out", 1, true);
                let p = GpuExpr::Local(0);
                let d = bin(GpuBinaryOp::Sub, math(GpuMathFn::Sqrt, vec![math(GpuMathFn::Dot, vec![p.clone(), p])]), lit(1.0));
                vec![
                    GpuStmt::Let {
                        id: 0,
                        name: "p".into(),
                        ty: GpuType::Vector {
                            size: GpuVecSize::Tri,
                            scalar: slime_gpu::GpuScalar::F32,
                        },
                        init: load_idx(a, i.clone()),
                        mutable: false,
                    },
                    store_idx(out, i, d),
                ]
            }),
        ),
        (
            "k18_reinhard_tonemap",
            make_compute("k18_reinhard_tonemap", |m, i| {
                let a = f32_global(m, "a", 0, false);
                let out = f32_global(m, "out", 1, true);
                let x = GpuExpr::Local(0);
                vec![
                    GpuStmt::Let {
                        id: 0,
                        name: "x".into(),
                        ty: GpuType::f32(),
                        init: math(GpuMathFn::Max, vec![load_idx(a, i.clone()), lit(0.0)]),
                        mutable: false,
                    },
                    store_idx(out, i, bin(GpuBinaryOp::Div, x.clone(), bin(GpuBinaryOp::Add, x, lit(1.0)))),
                ]
            }),
        ),
        (
            "k19_inv_sqrt",
            build_unary_math_op("k19_inv_sqrt", GpuMathFn::InverseSqrt),
        ),
        (
            "k20_hypot",
            build_binary_math_op("k20_hypot", GpuMathFn::Hypot),
        ),
        ("k21_exp", build_unary_math_op("k21_exp", GpuMathFn::Exp)),
        ("k22_exp2", build_unary_math_op("k22_exp2", GpuMathFn::Exp2)),
        ("k23_log", build_unary_math_op("k23_log", GpuMathFn::Log)),
        ("k24_log2", build_unary_math_op("k24_log2", GpuMathFn::Log2)),
        ("k25_sin", build_unary_math_op("k25_sin", GpuMathFn::Sin)),
        ("k26_cos", build_unary_math_op("k26_cos", GpuMathFn::Cos)),
        ("k27_tan", build_unary_math_op("k27_tan", GpuMathFn::Tan)),
        ("k28_atan", build_unary_math_op("k28_atan", GpuMathFn::Atan)),
        ("k29_atan2", build_binary_math_op("k29_atan2", GpuMathFn::Atan2)),
        ("k30_pow", build_binary_math_op("k30_pow", GpuMathFn::Pow)),
    ]
}

fn main() {
    let out_arg = env::args()
        .nth(1)
        .unwrap_or_else(|| "target/m01-fixtures".into());
    let out_dir = Path::new(&out_arg);
    fs::create_dir_all(out_dir).expect("create output dir");

    let exact_opts = CompileOptions::default();
    let guarded_opts = CompileOptions::default().with_exact_profile(metal_guarded_native_profile());
    let fast_opts = CompileOptions::default().with_within_ulps(4);

    let kernels = build_30_kernels();
    assert_eq!(kernels.len(), 30, "expected exactly 30 kernels");
    for (name, module) in &kernels {
        emit_variant(out_dir, name, "fast", module, &fast_opts);
        emit_variant(out_dir, name, "exact", module, &exact_opts);
        if matches!(*name, "k04_div" | "k05_sqrt" | "k06_fma" | "k09_ratio_clamp" | "k12_dot3_sqrt" | "k13_normalize3" | "k15_smoothstep" | "k16_quadratic_disc" | "k17_sphere_sdf" | "k18_reinhard_tonemap") {
            emit_variant(out_dir, name, "native_guarded", module, &guarded_opts);
        }
    }

    // Extra unary ops outside the 30 kernels for exhaustive 2^32 testing.
    for (name, func) in [
        ("ex_asin", GpuMathFn::Asin),
        ("ex_acos", GpuMathFn::Acos),
    ] {
        let m = build_unary_math_op(name, func);
        emit_variant(out_dir, name, "fast", &m, &fast_opts);
        emit_variant(out_dir, name, "exact", &m, &exact_opts);
    }

    println!("Emitted {} M01 kernels (exact, fast, native_guarded) + asin/acos to {}", kernels.len(), out_dir.display());
}
