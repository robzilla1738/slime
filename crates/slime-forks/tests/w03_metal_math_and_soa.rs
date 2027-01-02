//! Tests for Wave 1C `MTLMathModeSafe` integration, compiled `GpuModule` fork
//! dispatch on live Apple Metal GPU, and SoA columnar storage for all domains.

use std::path::PathBuf;
use std::time::Instant;

use slime_forks::{
    build_match_forks, build_physics_forks, build_retry_forks, build_shop_forks,
    dispatch_compiled_fork_metal, hash_physics_batch, run_physics_metal_gpu,
    run_physics_metal_gpu_with_math_mode, run_physics_scalar, MatchColumns, MetalMathMode,
    RetryColumns, ShopColumns, DEFAULT_PHYSICS_TICKS, PHYSICS_MSL_NATIVE_F32_SOURCE,
    PHYSICS_MSL_SOURCE,
};
use slime_gpu::{
    compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuBinaryOp, GpuBuiltin,
    GpuExpr, GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuModule, GpuParam, GpuPlace,
    GpuReturn, GpuStage, GpuStmt, GpuType, PointwiseDispatch,
};

fn metal_runtime_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_GPU_METAL") {
        let path = PathBuf::from(p);
        if path.exists() {
            return Some(path);
        }
    }
    None
}

fn build_sample_compiled_bundle() -> slime_gpu::CompiledGpuBundle {
    let mut m = GpuModule::new("fork_scale_add");
    let gid_in = m.add_global(GpuGlobalVar {
        name: "k_in".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::StorageRead,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let gid_out = m.add_global(GpuGlobalVar {
        name: "k_out".into(),
        group: 0,
        binding: 1,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(GpuType::f32()),
        source_table: None,
        source_column: None,
    });
    let gid_cnt = m.add_global(GpuGlobalVar {
        name: "k_count".into(),
        group: 0,
        binding: 2,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::u32(),
        source_table: None,
        source_column: None,
    });
    let gid_x = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let entry = m.add_function(GpuFunction {
        name: "k_main".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body: vec![GpuStmt::If {
            cond: GpuExpr::Binary {
                op: GpuBinaryOp::Lt,
                lhs: Box::new(gid_x.clone()),
                rhs: Box::new(GpuExpr::Global(gid_cnt)),
            },
            then_body: vec![GpuStmt::Assign {
                target: GpuPlace::global(gid_out).index(gid_x.clone()),
                value: GpuExpr::Binary {
                    op: GpuBinaryOp::Add,
                    lhs: Box::new(GpuExpr::Binary {
                        op: GpuBinaryOp::Mul,
                        lhs: Box::new(GpuExpr::Index {
                            base: Box::new(GpuExpr::Global(gid_in)),
                            index: Box::new(gid_x.clone()),
                        }),
                        rhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(1.5))),
                    }),
                    rhs: Box::new(GpuExpr::Literal(GpuLiteral::F32(0.25))),
                },
            }],
            else_body: Vec::new(),
        }],
    });
    m.pointwise.insert(
        entry.0,
        PointwiseDispatch {
            width: 64,
            inputs: vec!["k_in".into()],
            output: "k_out".into(),
            count: "k_count".into(),
        },
    );
    compile_gpu_module(&m, &BackendLimits::default(), &CompileOptions::default())
        .expect("compile sample bundle")
}

#[test]
fn domain_soa_columns_roundtrip_and_reject_truncation() {
    let shops = build_shop_forks(17);
    let sc = ShopColumns::pack(&shops);
    assert_eq!(sc.len(), 17);
    assert!(!sc.is_empty());
    assert_eq!(sc.unpack(), shops);
    let sb = sc.to_le_bytes();
    assert!(ShopColumns::from_le_bytes(17, &sb[..sb.len() - 4]).is_none());
    assert_eq!(ShopColumns::from_le_bytes(17, &sb).expect("shop bytes").unpack(), shops);
    assert!(ShopColumns::pack(&[]).is_empty());

    let matches = build_match_forks(19);
    let mc = MatchColumns::pack(&matches);
    assert_eq!(mc.len(), 19);
    assert_eq!(mc.unpack(), matches);
    let mb = mc.to_le_bytes();
    assert!(MatchColumns::from_le_bytes(19, &mb[..mb.len() - 4]).is_none());
    assert_eq!(MatchColumns::from_le_bytes(19, &mb).expect("match bytes").unpack(), matches);

    let retries = build_retry_forks(23);
    let rc = RetryColumns::pack(&retries);
    assert_eq!(rc.len(), 23);
    assert_eq!(rc.unpack(), retries);
    let rb = rc.to_le_bytes();
    assert!(RetryColumns::from_le_bytes(23, &rb[..rb.len() - 4]).is_none());
    assert_eq!(RetryColumns::from_le_bytes(23, &rb).expect("retry bytes").unpack(), retries);
}

#[test]
fn metal_math_mode_safe_and_default_physics_parity_and_speedup() {
    let Some(rt) = metal_runtime_path() else {
        eprintln!("SKIP: SLIME_GPU_METAL not set");
        return;
    };
    let init = build_physics_forks(10_000, false);
    let t0 = Instant::now();
    let cpu = run_physics_scalar(&init, DEFAULT_PHYSICS_TICKS);
    let cpu_ns = t0.elapsed().as_nanos() as u64;
    let cpu_hash = hash_physics_batch(&cpu);

    let default_gpu = run_physics_metal_gpu(
        &rt,
        &init,
        DEFAULT_PHYSICS_TICKS,
        "slime_forks_physics",
        PHYSICS_MSL_SOURCE,
    )
    .expect("default pure-u32 Metal physics");
    assert_eq!(hash_physics_batch(&default_gpu.worlds), cpu_hash);

    // Negative control: stripping `#pragma clang fp contract(off)` exposes
    // FMA contraction drift on Apple Metal 4 even under `MTLMathModeSafe`.
    let without_pragma = PHYSICS_MSL_NATIVE_F32_SOURCE
        .strip_prefix("#pragma clang fp contract(off)\n")
        .expect("pragma header");
    let drifted = run_physics_metal_gpu_with_math_mode(
        &rt,
        &init,
        DEFAULT_PHYSICS_TICKS,
        "slime_forks_physics_native_f32",
        without_pragma,
        MetalMathMode::Safe,
    )
    .expect("negative control without pragma");
    assert_ne!(
        hash_physics_batch(&drifted.worlds),
        cpu_hash,
        "expected Metal FMA contraction drift when fp contract(off) is stripped"
    );

    let safe_gpu = run_physics_metal_gpu_with_math_mode(
        &rt,
        &init,
        DEFAULT_PHYSICS_TICKS,
        "slime_forks_physics_native_f32",
        PHYSICS_MSL_NATIVE_F32_SOURCE,
        MetalMathMode::Safe,
    )
    .expect("MTLMathModeSafe native f32 Metal physics");
    let mut mismatches = 0usize;
    let mut first = None;
    for (i, (cw, gw)) in cpu.iter().zip(&safe_gpu.worlds).enumerate() {
        let (n, d) = cw.diff_bits(gw);
        if n > 0 {
            mismatches += n;
            if first.is_none() {
                first = Some((i, d));
            }
        }
    }
    let def_k_ns = default_gpu.gpu_kernel_ns.unwrap_or(0);
    let safe_k_ns = safe_gpu.gpu_kernel_ns.unwrap_or(0);
    eprintln!(
        "10k_physics device={} arch={} cpu_ms={:.2} default_u32_kernel_ms={:.2} default_u32_wall_ms={:.2} safe_f32_kernel_ms={:.2} safe_f32_wall_ms={:.2} safe_kernel_speedup={:.2}x safe_wall_speedup={:.2}x mismatches={mismatches} first={first:?}",
        safe_gpu.device.device_name,
        safe_gpu.device.architecture,
        cpu_ns as f64 / 1e6,
        def_k_ns as f64 / 1e6,
        default_gpu.total_wall_ns as f64 / 1e6,
        safe_k_ns as f64 / 1e6,
        safe_gpu.total_wall_ns as f64 / 1e6,
        if safe_k_ns > 0 { cpu_ns as f64 / safe_k_ns as f64 } else { 0.0 },
        if safe_gpu.total_wall_ns > 0 { cpu_ns as f64 / safe_gpu.total_wall_ns as f64 } else { 0.0 },
    );
    assert_eq!(
        mismatches, 0,
        "MTLMathModeSafe native f32 diverged from scalar CPU: first={first:?}"
    );
}

#[test]
fn dispatch_compiled_fork_metal_executes_bundle_and_fails_closed() {
    let Some(rt) = metal_runtime_path() else {
        eprintln!("SKIP: SLIME_GPU_METAL not set");
        return;
    };
    let bundle = build_sample_compiled_bundle();
    let count = 1024u32;
    let in_vals: Vec<f32> = (0..count).map(|i| (i as f32) * 0.25 - 64.0).collect();
    let in_bytes: Vec<u8> = in_vals.iter().flat_map(|v| v.to_le_bytes()).collect();
    let run = dispatch_compiled_fork_metal(
        &rt,
        &bundle,
        &[&in_bytes],
        count,
        (count as u64) * 4,
        MetalMathMode::Safe,
    )
    .expect("dispatch compiled bundle on Metal");
    for (i, chunk) in run.output_bytes.chunks_exact(4).enumerate() {
        let got = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let exp = (in_vals[i] * 1.5 + 0.25).to_bits();
        assert_eq!(got, exp, "lane {i}");
    }

    // Wrong input count must fail closed.
    assert!(dispatch_compiled_fork_metal(&rt, &bundle, &[], count, 4, MetalMathMode::Safe).is_err());

    // Empty batch still compiles and validates the shader (never silently bypasses bad MSL).
    let mut bad_bundle = bundle.clone();
    bad_bundle.shaders.msl = "not valid metal source".into();
    assert!(dispatch_compiled_fork_metal(&rt, &bad_bundle, &[&in_bytes], 0, 0, MetalMathMode::Safe).is_err());
    let empty_ok = dispatch_compiled_fork_metal(&rt, &bundle, &[&in_bytes], 0, 0, MetalMathMode::Safe)
        .expect("valid shader with count=0");
    assert!(empty_ok.output_bytes.is_empty());

    // FMA-sensitive input proving `dispatch_compiled_fork_metal(..., Safe)` disables contraction.
    let fma_vals = [1.0f32 + f32::EPSILON, 1.0f32 + 3.0 * f32::EPSILON];
    let fma_bytes: Vec<u8> = fma_vals.iter().flat_map(|v| v.to_le_bytes()).collect();
    let fma_run = dispatch_compiled_fork_metal(
        &rt,
        &bundle,
        &[&fma_bytes],
        2,
        8,
        MetalMathMode::Safe,
    )
    .expect("FMA-sensitive safe dispatch");
    for (i, chunk) in fma_run.output_bytes.chunks_exact(4).enumerate() {
        let got = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let exp = (fma_vals[i] * 1.5 + 0.25).to_bits();
        assert_eq!(got, exp, "FMA-sensitive lane {i}");
    }
}
