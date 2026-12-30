#![allow(clippy::unwrap_used)]

//! Proof-first baseline tests for M01 ("The same answer on every GPU").
//!
//! Against unmodified base `ecfcb32e`:
//! - Passing controls verify integer compute multi-backend emission and opt-in
//!   `div_rn` emission already work.
//! - Failing proofs verify that plain `f32` arithmetic (`+`, `*`, `/`, `sqrt`,
//!   `fma`, `<`, `sin`, `exp`, `log`) is NOT lowered to exact correctly-rounded
//!   helpers by default, that `E_GPU_PRECISION_LOSS` is absent, that
//!   `crates/slime-gpu/src/exact/` and `runtime/gpu-tests/` do not yet exist,
//!   and that `slime-gpu` has no exactness / `@within(ulps)` verification path.

use std::path::PathBuf;

use slime_gpu::{
    compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuBinaryOp, GpuBuiltin,
    GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuMathFn, GpuModule, GpuParam, GpuPlace,
    GpuReturn, GpuStage, GpuStmt, GpuType,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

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

fn build_f32_binop_module(name: &str, op: GpuBinaryOp) -> GpuModule {
    let mut m = GpuModule::new(name);
    let a = m.add_global(GpuGlobalVar {
        name: "a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let b = m.add_global(GpuGlobalVar {
        name: "b".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let i = swizzle_x(GpuExpr::Param(0));
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![store_idx(
            out,
            i.clone(),
            GpuExpr::Binary {
                op,
                lhs: Box::new(load_idx(a, i.clone())),
                rhs: Box::new(load_idx(b, i)),
            },
        )],
    });
    m
}

fn build_f32_math_module(name: &str, func: GpuMathFn, arity: usize) -> GpuModule {
    let mut m = GpuModule::new(name);
    let mut globals = Vec::new();
    for slot in 0..arity {
        globals.push(m.add_global(GpuGlobalVar {
            name: format!("in_{slot}"),
            group: 0,
            binding: slot as u32,
            space: GpuAddressSpace::StorageRead,
            ty: GpuType::runtime_array(GpuType::f32()),
            source_table: None,
            source_column: None,
        }));
    }
    let out = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: arity as u32,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let i = swizzle_x(GpuExpr::Param(0));
    let args = globals
        .into_iter()
        .map(|g| load_idx(g, i.clone()))
        .collect();
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![store_idx(out, i, GpuExpr::Math { func, args })],
    });
    m
}

#[test]
fn passing_control_integer_compute_emits_without_float_helpers() {
    let mut m = GpuModule::new("int_add_control");
    let a = m.add_global(GpuGlobalVar {
        name: "a".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let b = m.add_global(GpuGlobalVar {
        name: "b".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let out = m.add_global(GpuGlobalVar {
        name: "out".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::u32()),
        source_table: None,
        source_column: None,
    });
    let i = swizzle_x(GpuExpr::Param(0));
    m.add_function(GpuFunction {
        name: "main".into(),
        params: vec![gid_param()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![store_idx(
            out,
            i.clone(),
            GpuExpr::Binary {
                op: GpuBinaryOp::Add,
                lhs: Box::new(load_idx(a, i.clone())),
                rhs: Box::new(load_idx(b, i)),
            },
        )],
    });
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("integer add compiles across 4 backends");
    assert!(!bundle.shaders.wgsl.contains("slime_exact_"));
    assert!(!bundle.shaders.msl.contains("slime_exact_"));
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(!bundle.shaders.hlsl.is_empty());
}

#[test]
fn passing_control_explicit_div_rn_helper_emitted() {
    let m = build_f32_math_module("explicit_div_rn", GpuMathFn::DivRn, 2);
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("div_rn compiles");
    assert_eq!(bundle.shaders.wgsl.matches("fn slime_div_rn(").count(), 1);
}

#[test]
fn baseline_gap_exact_modules_and_gpu_tests_exist() {
    let root = repo_root();
    assert!(
        root.join("crates/slime-gpu/src/exact/mod.rs").exists(),
        "crates/slime-gpu/src/exact/mod.rs missing"
    );
    assert!(
        root.join("runtime/gpu-tests/README.md").exists(),
        "runtime/gpu-tests/README.md missing"
    );
    assert!(
        root.join("runtime/gpu-tests/exact_oracle.h").exists(),
        "runtime/gpu-tests/exact_oracle.h missing"
    );
}

#[test]
fn baseline_gap_default_f32_div_is_exact_by_default() {
    let m = build_f32_binop_module("default_f32_div", GpuBinaryOp::Div);
    let bundle = compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("f32 div compiles");
    assert!(
        bundle.shaders.wgsl.contains("slime_exact_div("),
        "default f32 `/` must lower to exact helper in WGSL, got:\n{}",
        bundle.shaders.wgsl
    );
    assert!(bundle.shaders.msl.contains("slime_exact_div("));
    assert!(bundle.shaders.hlsl.contains("slime_exact_div("));
}

#[test]
fn baseline_gap_default_f32_add_mul_sqrt_fma_are_exact_by_default() {
    let add_b = compile_gpu_module(
        &build_f32_binop_module("default_f32_add", GpuBinaryOp::Add),
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .unwrap();
    assert!(
        add_b.shaders.wgsl.contains("slime_exact_add("),
        "default f32 `+` must lower to exact helper"
    );

    let mul_b = compile_gpu_module(
        &build_f32_binop_module("default_f32_mul", GpuBinaryOp::Mul),
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .unwrap();
    assert!(
        mul_b.shaders.wgsl.contains("slime_exact_mul("),
        "default f32 `*` must lower to exact helper"
    );

    let sqrt_b = compile_gpu_module(
        &build_f32_math_module("default_f32_sqrt", GpuMathFn::Sqrt, 1),
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .unwrap();
    assert!(
        sqrt_b.shaders.wgsl.contains("slime_exact_sqrt("),
        "default f32 `sqrt` must lower to exact helper"
    );

    let fma_b = compile_gpu_module(
        &build_f32_math_module("default_f32_fma", GpuMathFn::Fma, 3),
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .unwrap();
    assert!(
        fma_b.shaders.wgsl.contains("slime_exact_fma("),
        "default f32 `fma` must lower to exact helper"
    );
}

#[test]
fn baseline_gap_default_f32_transcendentals_are_exact_by_default() {
    for (name, func, arity, helper) in [
        ("default_sin", GpuMathFn::Sin, 1, "slime_exact_sin("),
        ("default_cos", GpuMathFn::Cos, 1, "slime_exact_cos("),
        ("default_exp", GpuMathFn::Exp, 1, "slime_exact_exp("),
        // Naga 24's namer appends `_` to identifiers ending in digits.
        ("default_exp2", GpuMathFn::Exp2, 1, "slime_exact_exp2_("),
        ("default_log", GpuMathFn::Log, 1, "slime_exact_log("),
        ("default_log2", GpuMathFn::Log2, 1, "slime_exact_log2_("),
    ] {
        let bundle = compile_gpu_module(
            &build_f32_math_module(name, func, arity),
            &BackendLimits::default(),
            &CompileOptions::default(),
        )
        .unwrap();
        assert!(
            bundle.shaders.wgsl.contains(helper),
            "{name} must lower to `{helper}` in exact-by-default mode"
        );
    }
}

#[test]
fn baseline_gap_precision_loss_diagnostic_registered() {
    let explain_rs =
        std::fs::read_to_string(repo_root().join("crates/slime-diagnostics/src/explain.rs"))
            .unwrap();
    assert!(
        explain_rs.contains("\"E_GPU_PRECISION_LOSS\""),
        "E_GPU_PRECISION_LOSS diagnostic explanation missing"
    );
}
