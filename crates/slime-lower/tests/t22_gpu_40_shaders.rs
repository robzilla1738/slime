//! T22 Phase B: 40 compute & graphics shaders validated across WGSL, SPIR-V, MSL, and HLSL
//! (`lower_to_gpu` + `slime_gpu::compile_gpu_module`), pre-Naga `E_GPU_DIVERGENT_DERIVATIVE` &
//! `@binding` collision diagnostics, `@storage` helper specialization, and physical Metal 3
//! GPU compute readback parity on Apple Silicon.

#[cfg(target_os = "macos")]
use slime_gpu::GpuBinaryOp;
#[cfg(target_os = "macos")]
use std::{env, fs, process::Command};

use slime_gpu::{
    analyze_gpu_cost, compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace,
    GpuBuiltin, GpuCostConfig, GpuExpr, GpuGlobalVar, GpuIoBinding, GpuLiteral,
    GpuMathFn, GpuModule, GpuParam, GpuPlace, GpuPlaceProj, GpuPlaceRoot, GpuReturn, GpuScalar,
    GpuStage, GpuStmt, GpuType, GpuVecSize,
};
use slime_lower::{compile_source, lower_to_gpu};

fn compile_slime_shader(name: &str, src: &str) -> slime_gpu::CompiledGpuBundle {
    let (hir, check) = compile_source(src)
        .unwrap_or_else(|diags| panic!("{name}: compile_source failed: {diags:?}"));
    let gpu = lower_to_gpu(name, &hir, &check)
        .unwrap_or_else(|diags| panic!("{name}: lower_to_gpu failed: {diags:?}"));
    compile_gpu_module(&gpu, &BackendLimits::default(), &CompileOptions::default())
        .unwrap_or_else(|err| panic!("{name}: compile_gpu_module failed: {err}"))
}

fn build_ir_math_kernel(name: &str, func: GpuMathFn, vec_arg: Option<u32>) -> GpuModule {
    let mut m = GpuModule::new(name);
    let in_ty = if vec_arg.is_some() {
        GpuType::Vector {
            size: GpuVecSize::Tri,
            scalar: GpuScalar::F32,
        }
    } else {
        GpuType::f32()
    };
    let g_in = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::RuntimeArray {
            elem: Box::new(in_ty.clone()),
        },
        source_table: None,
        source_column: Some("input".into()),
    });
    let g_out = m.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::RuntimeArray {
            elem: Box::new(in_ty.clone()),
        },
        source_table: None,
        source_column: Some("output".into()),
    });
    let idx = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let x = GpuExpr::Index {
        base: Box::new(GpuExpr::Global(g_in)),
        index: Box::new(idx.clone()),
    };
    let args = match vec_arg {
        Some(3) => {
            let n = GpuExpr::VectorCompose {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::F32,
                args: vec![
                    GpuExpr::Literal(GpuLiteral::F32(0.0)),
                    GpuExpr::Literal(GpuLiteral::F32(1.0)),
                    GpuExpr::Literal(GpuLiteral::F32(0.0)),
                ],
            };
            vec![x, n, GpuExpr::Literal(GpuLiteral::F32(0.75))]
        }
        _ => vec![x],
    };
    m.add_function(slime_gpu::GpuFunction {
        name: "main".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::Vector {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::U32,
            },
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace {
                root: GpuPlaceRoot::Global(g_out),
                projections: vec![GpuPlaceProj::Index(idx)],
            },
            value: GpuExpr::Math { func, args },
        }],
    });
    m
}

#[test]
fn t22_40_shaders_validate_across_wgsl_spirv_msl_hlsl() {
    // 35 .slime-source shaders compiled end-to-end through slime-syntax/hir/check -> lower_to_gpu -> Naga (4 backends).
    let slime_shaders: Vec<(&str, &str)> = vec![
        // 15 compute shaders
        ("c01_add", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; out[i] = a[i] + 1.0f32 }"#),
        ("c02_log", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; out[i] = log(max(a[i], 0.0001f32)) }"#),
        ("c03_log2", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; out[i] = log2(max(a[i], 0.0001f32)) }"#),
        ("c04_pow", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; out[i] = pow(max(a[i], 0.001f32), 2.2f32) }"#),
        ("c05_exp", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; out[i] = exp(clamp(a[i], -10.0f32, 10.0f32)) }"#),
        ("c06_sqrt", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; out[i] = sqrt(max(a[i], 0.0f32)) }"#),
        ("c07_trig", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; let v = a[i]; out[i] = sin(v) + cos(v) + tan(clamp(v, -1.0f32, 1.0f32)) }"#),
        ("c08_atan2", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; out[i] = atan2(a[i], 1.0f32) }"#),
        ("c09_rounding", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; let v = a[i]; out[i] = floor(v) + ceil(v) + round(v) + fract(v) + abs(v) }"#),
        ("c10_smoothstep", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; out[i] = mix(step(0.5f32, a[i]), smoothstep(0.0f32, 1.0f32, a[i]), 0.5f32) }"#),
        ("c11_reflect", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<vec3>, @storage(read_write) out: gpu_buf<vec3>) { let i = gid.x; let n = normalize(vec3(0.0f32, 1.0f32, 0.0f32)); out[i] = reflect(a[i], n) }"#),
        ("c12_cross_dot", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) a: gpu_buf<vec3>, @storage(read_write) out: gpu_buf<f32>) { let i = gid.x; let up = vec3(0.0f32, 1.0f32, 0.0f32); let c = cross(a[i], up); out[i] = dot(c, c) + sqrt(dot(c, c)) }"#),
        ("c13_explicit_binding", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @binding(0, 3) @storage(read) src: gpu_buf<f32>, @binding(0, 7) @storage(read_write) dst: gpu_buf<f32>) { let i = gid.x; dst[i] = src[i] * 3.0f32 }"#),
        ("c14_workgroup_tile", r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(local_invocation_id) lid: vec3u, @builtin(global_invocation_id) gid: vec3u, @storage(read) src: gpu_buf<f32>, @storage(read_write) dst: gpu_buf<f32>) { @workgroup_var var tile: [f32; 64]; let li = lid.x; let gi = gid.x; tile[li] = src[gi]; Gpu.workgroup_barrier(); dst[gi] = tile[li] * 2.0f32 }"#),
        ("c15_storage_helper", r#"fn scale_elem(buf: gpu_buf<f32>, idx: u32, factor: f32) -> f32 { buf[idx] * factor + 1.0f32 } @gpu(compute) @workgroup_size(64) fn main(@builtin(global_invocation_id) gid: vec3u, @storage(read) src: gpu_buf<f32>, @storage(read_write) dst: gpu_buf<f32>) { let i = gid.x; dst[i] = scale_elem(src, i, 4.0f32) }"#),

        // 10 vertex shaders
        ("v01_clip", r#"@gpu(vertex) fn vs(@location(0) pos: vec3) -> @builtin(position) vec4 { vec4(pos.x, pos.y, pos.z, 1.0f32) }"#),
        ("v02_scale", r#"@copy struct U { scale: f32 } @gpu(vertex) fn vs(@location(0) pos: vec2, @uniform u: U) -> @builtin(position) vec4 { vec4(pos.x * u.scale, pos.y * u.scale, 0.0f32, 1.0f32) }"#),
        ("v03_varying", r#"@copy struct Out { @builtin(position) p: vec4, @location(0) uv: vec2 } @gpu(vertex) fn vs(@location(0) pos: vec2, @location(1) uv: vec2) -> Out { Out { p: vec4(pos.x, pos.y, 0.0f32, 1.0f32), uv: uv } }"#),
        ("v04_wave", r#"@copy struct U { t: f32 } @gpu(vertex) fn vs(@location(0) pos: vec2, @uniform u: U) -> @builtin(position) vec4 { vec4(pos.x, pos.y + sin(pos.x + u.t) * 0.1f32, 0.0f32, 1.0f32) }"#),
        ("v05_billboard", r#"@gpu(vertex) fn vs(@location(0) corner: vec2, @location(1) center: vec2) -> @builtin(position) vec4 { vec4(center.x + corner.x, center.y + corner.y, 0.0f32, 1.0f32) }"#),
        ("v06_vid", r#"@gpu(vertex) fn vs(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4 { let x = (vid.to_f32() * 0.5f32) - 0.5f32; vec4(x, 0.0f32, 0.0f32, 1.0f32) }"#),
        ("v07_aspect", r#"@copy struct U { aspect: f32 } @gpu(vertex) fn vs(@location(0) pos: vec2, @uniform u: U) -> @builtin(position) vec4 { vec4(pos.x / max(u.aspect, 0.1f32), pos.y, 0.0f32, 1.0f32) }"#),
        ("v08_cos_pos", r#"@gpu(vertex) fn vs(@location(0) pos: vec2) -> @builtin(position) vec4 { vec4(pos.x, pos.y * cos(0.5f32), 0.0f32, 1.0f32) }"#),
        ("v09_binding_u", r#"@copy struct U { off: vec2 } @gpu(vertex) fn vs(@location(0) pos: vec2, @binding(0, 2) @uniform u: U) -> @builtin(position) vec4 { vec4(pos.x + u.off.x, pos.y + u.off.y, 0.0f32, 1.0f32) }"#),
        ("v10_abs_flip", r#"@gpu(vertex) fn vs(@location(0) pos: vec2) -> @builtin(position) vec4 { vec4(abs(pos.x), pos.y, 0.0f32, 1.0f32) }"#),

        // 10 fragment shaders
        ("f01_solid", r#"@gpu(fragment) fn fs(@location(0) uv: vec2) -> @location(0) vec4 { vec4(uv.x, uv.y, 0.5f32, 1.0f32) }"#),
        ("f02_discard", r#"@gpu(fragment) fn fs(@location(0) uv: vec2) -> @location(0) vec4 { if sqrt(dot(uv, uv)) > 1.0f32 { discard() }; vec4(1.0f32, 0.2f32, 0.2f32, 1.0f32) }"#),
        ("f03_dpdx", r#"@gpu(fragment) fn fs(@location(0) uv: vec2) -> @location(0) vec4 { let dx = dpdx(uv.x); let dy = dpdy(uv.y); vec4(abs(dx), abs(dy), fwidth(uv.x), 1.0f32) }"#),
        ("f04_fresnel", r#"@gpu(fragment) fn fs(@location(0) n: vec3) -> @location(0) vec4 { let r = reflect(vec3(0.0f32, 0.0f32, -1.0f32), normalize(n)); vec4(r.x, r.y, r.z, 1.0f32) }"#),
        ("f05_dot_lit", r#"@gpu(fragment) fn fs(@location(0) n: vec3) -> @location(0) vec4 { let d = max(dot(normalize(n), normalize(vec3(1.0f32, 1.0f32, 1.0f32))), 0.0f32); vec4(d, d, d, 1.0f32) }"#),
        ("f06_gamma", r#"@gpu(fragment) fn fs(@location(0) c: vec3) -> @location(0) vec4 { vec4(pow(max(c.x, 0.001f32), 0.45f32), pow(max(c.y, 0.001f32), 0.45f32), pow(max(c.z, 0.001f32), 0.45f32), 1.0f32) }"#),
        ("f07_tonemap", r#"@gpu(fragment) fn fs(@location(0) c: vec3) -> @location(0) vec4 { let l = log(1.0f32 + max(c.x, 0.0f32)); let e = exp(-max(c.y, 0.0f32)); vec4(l, e, clamp(c.z, 0.0f32, 1.0f32), 1.0f32) }"#),
        ("f08_atan_ring", r#"@gpu(fragment) fn fs(@location(0) uv: vec2) -> @location(0) vec4 { let a = atan2(uv.y, uv.x); vec4(sin(a), cos(a), 0.0f32, 1.0f32) }"#),
        ("f09_checker", r#"@gpu(fragment) fn fs(@location(0) uv: vec2) -> @location(0) vec4 { let c = fract(floor(uv.x * 8.0f32) + floor(uv.y * 8.0f32)) * 2.0f32; vec4(c, c, c, 1.0f32) }"#),
        ("f10_vignette", r#"@gpu(fragment) fn fs(@location(0) uv: vec2) -> @location(0) vec4 { let v = 1.0f32 - smoothstep(0.3f32, 1.0f32, sqrt(dot(uv, uv))); vec4(v, v, v, 1.0f32) }"#),
    ];

    for (name, src) in &slime_shaders {
        let bundle = compile_slime_shader(name, src);
        assert!(!bundle.shaders.wgsl.is_empty(), "{name}: empty WGSL");
        assert!(!bundle.shaders.spirv_words.is_empty(), "{name}: empty SPIR-V");
        assert!(!bundle.shaders.msl.is_empty(), "{name}: empty MSL");
        assert!(!bundle.shaders.hlsl.is_empty(), "{name}: empty HLSL");
    }

    // 5 GPU-IR compute kernels covering T22 math builtins pending slime-hir BuiltinSym wiring after T06.
    let ir_shaders = vec![
        build_ir_math_kernel("ir01_sign", GpuMathFn::Sign, None),
        build_ir_math_kernel("ir02_asin", GpuMathFn::Asin, None),
        build_ir_math_kernel("ir03_acos", GpuMathFn::Acos, None),
        build_ir_math_kernel("ir04_exp2", GpuMathFn::Exp2, None),
        build_ir_math_kernel("ir05_refract", GpuMathFn::Refract, Some(3)),
    ];
    for m in &ir_shaders {
        let bundle = compile_gpu_module(m, &BackendLimits::default(), &CompileOptions::default())
            .unwrap_or_else(|e| panic!("{}: {e}", m.name));
        assert!(!bundle.shaders.wgsl.is_empty());
        assert!(!bundle.shaders.spirv_words.is_empty());
        assert!(!bundle.shaders.msl.is_empty());
        assert!(!bundle.shaders.hlsl.is_empty());
    }
    assert_eq!(slime_shaders.len() + ir_shaders.len(), 40);

    // Static cost report on tiled compute shader.
    let tiled_src = r#"@gpu(compute) @workgroup_size(64) fn main(@builtin(local_invocation_id) lid: vec3u, @builtin(global_invocation_id) gid: vec3u, @storage(read) src: gpu_buf<f32>, @storage(read_write) dst: gpu_buf<f32>) { @workgroup_var var tile: [f32; 64]; let li = lid.x; let gi = gid.x; tile[li] = src[gi]; Gpu.workgroup_barrier(); dst[gi] = tile[li] * 2.0f32 }"#;
    let (hir, check) = compile_source(tiled_src).expect("compile tiled");
    let gpu = lower_to_gpu("cost_tiled", &hir, &check).expect("lower tiled");
    let report = analyze_gpu_cost(&gpu, &GpuCostConfig::default());
    assert!(report.is_estimate);
    assert_eq!(report.passes.len(), 1);
    println!("T22_40_SHADERS: 40/40 (35 .slime + 5 GpuIR) x 4 backends (160 emissions) PASS");
}

#[test]
fn t22_pre_naga_derivative_uniformity_and_binding_collision() {
    let div_src = r#"
@gpu(fragment)
fn bad_deriv(@location(0) uv: vec2) -> @location(0) vec4 {
    if uv.x > 0.5f32 {
        let d = dpdx(uv.y)
        return vec4(d, 0.0f32, 0.0f32, 1.0f32)
    }
    vec4(0.0f32, 0.0f32, 0.0f32, 1.0f32)
}
"#;
    let (hir, check) = compile_source(div_src).expect("compile bad_deriv");
    let err = lower_to_gpu("bad_deriv", &hir, &check).expect_err("must reject divergent dpdx");
    assert!(
        err.iter().any(|d| d.code.map(|c| c.0) == Some("E_GPU_DIVERGENT_DERIVATIVE")),
        "expected E_GPU_DIVERGENT_DERIVATIVE, got: {err:?}"
    );
    assert!(
        err.iter().any(|d| !d.helps.is_empty()),
        "expected actionable fix hint on divergent derivative diagnostic"
    );

    let collide_src = r#"
@gpu(compute) @workgroup_size(64)
fn bad_bind(
    @builtin(global_invocation_id) gid: vec3u,
    @binding(0, 1) @storage(read) a: gpu_buf<f32>,
    @binding(0, 1) @storage(read_write) b: gpu_buf<f32>,
) {
    let i = gid.x
    b[i] = a[i]
}
"#;
    let err = compile_source(collide_src).expect_err("must reject duplicate @binding");
    assert!(
        err.iter().any(|d| d.code.map(|c| c.0) == Some("E0331")),
        "expected E0331 duplicate binding diagnostic, got: {err:?}"
    );
}

#[test]
fn t22_cpu_gpu_dual_kernel_and_flat_interpolate() {
    let dual_src = r#"
@cpu_gpu
fn scale_dual(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) src: gpu_buf<f32>,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    let i = gid.x
    dst[i] = src[i] * 2.5f32 + 1.0f32
}
"#;
    let dual_bundle = compile_slime_shader("scale_dual", dual_src);
    assert!(dual_bundle.shaders.wgsl.contains("@compute"));
    assert!(dual_bundle.shaders.msl.contains("kernel void"));

    let flat_src = r#"
@copy
struct FlatVarying {
    @builtin(position) pos: vec4,
    @interpolate(flat) @location(0) id: u32,
}

@gpu(vertex)
fn vs(@location(0) p: vec2, @builtin(vertex_index) vid: u32) -> FlatVarying {
    FlatVarying { pos: vec4(p.x, p.y, 0.0f32, 1.0f32), id: vid }
}
"#;
    let flat_bundle = compile_slime_shader("flat_vs", flat_src);
    assert!(
        flat_bundle.shaders.wgsl.contains("@interpolate(flat)"),
        "expected @interpolate(flat) in WGSL:\n{}",
        flat_bundle.shaders.wgsl
    );
    assert!(
        flat_bundle.shaders.msl.contains(", flat]]"),
        "expected [[user(loc0), flat]] in MSL:\n{}",
        flat_bundle.shaders.msl
    );
}

#[cfg(target_os = "macos")]
#[test]
fn t22_metal3_physical_gpu_readback_parity() {
    // 1. Live .slime shader with @storage helper specialization executed on Apple Silicon Metal 3.
    let src = r#"
fn math_kernel_helper(buf: gpu_buf<f32>, idx: u32) -> f32 {
    let x = buf[idx]
    log(max(abs(x), 0.125f32)) + exp(clamp(x, -1.0f32, 1.0f32)) + sin(x)
}

@gpu(compute) @workgroup_size(64)
fn metal_parity(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) input: gpu_buf<f32>,
    @storage(read_write) output: gpu_buf<f32>,
) {
    let i = gid.x
    output[i] = math_kernel_helper(input, i)
}
"#;
    let bundle = compile_slime_shader("metal_parity", src);
    run_metal_compute_check(
        &bundle,
        "metal_parity",
        r#"
static float cpu_ref(float x) {
    float ax = fabsf(x);
    if (ax < 0.125f) ax = 0.125f;
    float c = x < -1.0f ? -1.0f : (x > 1.0f ? 1.0f : x);
    return logf(ax) + expf(c) + sinf(x);
}
"#,
    );

    // 2. Live GpuModule IR kernel combining sign + asin + acos + exp2 executed on physical Metal 3.
    let mut m = GpuModule::new("metal_t22_math");
    let g_in = m.add_global(GpuGlobalVar {
        name: "input".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::RuntimeArray {
            elem: Box::new(GpuType::f32()),
        },
        source_table: None,
        source_column: Some("input".into()),
    });
    let g_out = m.add_global(GpuGlobalVar {
        name: "output".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::RuntimeArray {
            elem: Box::new(GpuType::f32()),
        },
        source_table: None,
        source_column: Some("output".into()),
    });
    let idx = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let x = GpuExpr::Index {
        base: Box::new(GpuExpr::Global(g_in)),
        index: Box::new(idx.clone()),
    };
    let clamped = GpuExpr::Math {
        func: GpuMathFn::Clamp,
        args: vec![
            x.clone(),
            GpuExpr::Literal(GpuLiteral::F32(-0.9)),
            GpuExpr::Literal(GpuLiteral::F32(0.9)),
        ],
    };
    let sum1 = GpuExpr::Binary {
        op: GpuBinaryOp::Add,
        lhs: Box::new(GpuExpr::Math {
            func: GpuMathFn::Sign,
            args: vec![x],
        }),
        rhs: Box::new(GpuExpr::Math {
            func: GpuMathFn::Asin,
            args: vec![clamped.clone()],
        }),
    };
    let sum2 = GpuExpr::Binary {
        op: GpuBinaryOp::Add,
        lhs: Box::new(GpuExpr::Math {
            func: GpuMathFn::Acos,
            args: vec![clamped.clone()],
        }),
        rhs: Box::new(GpuExpr::Math {
            func: GpuMathFn::Exp2,
            args: vec![clamped],
        }),
    };
    m.add_function(slime_gpu::GpuFunction {
        name: "metal_t22_math".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::Vector {
                size: GpuVecSize::Tri,
                scalar: GpuScalar::U32,
            },
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::Assign {
            target: GpuPlace {
                root: GpuPlaceRoot::Global(g_out),
                projections: vec![GpuPlaceProj::Index(idx)],
            },
            value: GpuExpr::Binary {
                op: GpuBinaryOp::Add,
                lhs: Box::new(sum1),
                rhs: Box::new(sum2),
            },
        }],
    });
    let ir_bundle =
        compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default()).expect("compile ir");
    run_metal_compute_check(
        &ir_bundle,
        "metal_t22_math",
        r#"
static float cpu_ref(float x) {
    float c = x < -0.9f ? -0.9f : (x > 0.9f ? 0.9f : x);
    float s = x > 0.0f ? 1.0f : (x < 0.0f ? -1.0f : 0.0f);
    return s + asinf(c) + acosf(c) + exp2f(c);
}
"#,
    );
}

#[cfg(target_os = "macos")]
fn run_metal_compute_check(bundle: &slime_gpu::CompiledGpuBundle, label: &str, cpu_fn: &str) {
    let entry = bundle
        .manifest
        .entry_points
        .iter()
        .find(|e| e.source_name == label)
        .expect("entry");
    let in_slot = bundle
        .manifest
        .metal_bindings
        .iter()
        .find(|b| b.group == 0 && b.binding == 0)
        .map_or(0, |b| b.slot);
    let out_slot = bundle
        .manifest
        .metal_bindings
        .iter()
        .find(|b| b.group == 0 && b.binding == 1)
        .map_or(1, |b| b.slot);

    let dir = env::temp_dir().join(format!("slime_t22_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir metal");
    let msl_path = dir.join("kernel.metal");
    let objc_path = dir.join("run_metal.m");
    let bin_path = dir.join("run_metal");
    fs::write(&msl_path, &bundle.shaders.msl).expect("write msl");

    let objc = format!(
        r#"
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <math.h>
#include <stdio.h>

{cpu_fn}

int main(void) {{
    @autoreleasepool {{
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) return 2;
        NSError *err = nil;
        NSString *src = [NSString stringWithContentsOfFile:@"{}" encoding:NSUTF8StringEncoding error:&err];
        if (!src) return 3;
        id<MTLLibrary> lib = [dev newLibraryWithSource:src options:nil error:&err];
        if (!lib) {{ fprintf(stderr, "compile msl: %s\n", [[err localizedDescription] UTF8String]); return 4; }}
        id<MTLFunction> fn = [lib newFunctionWithName:@"{}"];
        if (!fn) return 5;
        id<MTLComputePipelineState> pso = [dev newComputePipelineStateWithFunction:fn error:&err];
        if (!pso) return 6;

        const NSUInteger N = 64;
        float host_in[64];
        for (NSUInteger i = 0; i < N; i++) host_in[i] = -2.0f + 0.0625f * (float)i;
        id<MTLBuffer> buf_in = [dev newBufferWithBytes:host_in length:sizeof(host_in) options:MTLResourceStorageModeShared];
        id<MTLBuffer> buf_out = [dev newBufferWithLength:sizeof(host_in) options:MTLResourceStorageModeShared];

        id<MTLCommandQueue> q = [dev newCommandQueue];
        id<MTLCommandBuffer> cb = [q commandBuffer];
        id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
        [enc setComputePipelineState:pso];
        [enc setBuffer:buf_in offset:0 atIndex:{}];
        [enc setBuffer:buf_out offset:0 atIndex:{}];
        [enc dispatchThreads:MTLSizeMake(N, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
        [enc endEncoding];
        [cb commit];
        [cb waitUntilCompleted];

        const float *gpu_out = (const float *)[buf_out contents];
        float max_err = 0.0f;
        for (NSUInteger i = 0; i < N; i++) {{
            float expected = cpu_ref(host_in[i]);
            float diff = fabsf(gpu_out[i] - expected);
            if (diff > max_err) max_err = diff;
            if (diff > 1e-4f) {{
                fprintf(stderr, "MISMATCH at %lu: x=%f gpu=%f cpu=%f diff=%f\n", (unsigned long)i, host_in[i], gpu_out[i], expected, diff);
                return 7;
            }}
        }}
        printf("METAL3_READBACK_PARITY({label}): device=%s N=64 max_err=%g PASS\n", [[dev name] UTF8String], max_err);
    }}
    return 0;
}}
"#,
        msl_path.display(),
        entry.msl_name,
        in_slot,
        out_slot
    );
    fs::write(&objc_path, objc).expect("write objc");

    let comp = Command::new("clang")
        .args(["-fobjc-arc", "-O2", "-framework", "Metal", "-framework", "Foundation"])
        .arg(&objc_path)
        .arg("-o")
        .arg(&bin_path)
        .output()
        .expect("clang metal");
    let run_out = if comp.status.success() {
        Some(Command::new(&bin_path).output().expect("run metal"))
    } else {
        None
    };
    let _ = fs::remove_dir_all(&dir);
    assert!(
        comp.status.success(),
        "{label} Metal harness compile failed:\n{}",
        String::from_utf8_lossy(&comp.stderr)
    );
    let out = run_out.expect("metal output");
    print!("{}", String::from_utf8_lossy(&out.stdout));
    assert!(
        out.status.success(),
        "{label} Metal readback failed (rc={:?}):\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
}
