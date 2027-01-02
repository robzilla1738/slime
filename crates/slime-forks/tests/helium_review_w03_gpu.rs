//! Independent adversarial tests for `helium-w03-forks` (`5e723a7d`):
//! SoA column round-trips & bounds, `dispatch_compiled_fork_metal` fail-closed limits,
//! and `MetalMathMode::Safe` + `#pragma clang fp contract(off)` edge-float bit parity.

#[cfg(target_os = "macos")]
use std::path::PathBuf;

#[cfg(target_os = "macos")]
use slime_forks::{dispatch_compiled_fork_metal, MetalMathMode, PHYSICS_MSL_NATIVE_F32_SOURCE};
use slime_forks::{
    MatchColumns, MatchWorld, RetryColumns, RetryWorld, ShopColumns, ShopWorld,
};
#[cfg(target_os = "macos")]
use slime_gpu::{
    compile_gpu_module, exact::startup_test::build_startup_probe_module,
    ir::PointwiseDispatch, naga_emit::CompileOptions, validate::BackendLimits, BufferDesc,
    BufferUsage, DispatchMode, GpuBackendDriver, GpuErrorKind, MemoryKind, NativeGpuDriver,
    QueueId,
};

#[cfg(target_os = "macos")]
fn metal_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_GPU_METAL") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.slime-local/targets/rev-w03/slime_gpu_metal")
}

#[test]
fn shop_match_retry_columns_extreme_values_empty_and_length_reject() {
    let shops = vec![
        ShopWorld {
            price_cents: i64::MIN,
            unit_cost_cents: i64::MAX,
            stock: -1,
            base_demand: 0,
            elasticity_per_dollar: i64::MIN + 1,
            fixed_cost_cents: i64::MAX - 1,
            seed: u64::MAX,
            revenue_cents: -42,
            profit_cents: 42,
            units_sold: 1_000_000_000_007,
            stockout_units: -9_999_999_999,
        },
        ShopWorld::base(),
    ];
    let sc = ShopColumns::pack(&shops);
    assert_eq!(sc.len(), 2);
    assert_eq!(sc.unpack(), shops);
    let sb = sc.to_le_bytes();
    assert_eq!(ShopColumns::from_le_bytes(2, &sb).expect("exact").unpack(), shops);
    assert!(ShopColumns::from_le_bytes(2, &sb[..sb.len() - 1]).is_none());
    assert!(ShopColumns::from_le_bytes(3, &sb).is_none());
    assert!(ShopColumns::pack(&[]).is_empty());
    assert!(ShopColumns::from_le_bytes(0, &[]).expect("empty").is_empty());
    assert!(ShopColumns::from_le_bytes(0, &[0u8]).is_none());

    let mut m0 = MatchWorld::base();
    m0.x = [i32::MIN, i32::MAX, -1, 0];
    m0.z = [0, -1, i32::MIN + 1, i32::MAX - 1];
    m0.vx = [1, -2, 3, -4];
    m0.vz = [-5, 6, -7, 8];
    m0.score = [u32::MAX, 0, 1, 0xDEAD_BEEF];
    m0.input_delay = u32::MAX;
    m0.contacts = 0x1234_5678;
    m0.seed = 0xFEDC_BA98_7654_3210;
    let matches = vec![m0];
    let mc = MatchColumns::pack(&matches);
    assert_eq!(mc.unpack(), matches);
    let mb = mc.to_le_bytes();
    assert_eq!(MatchColumns::from_le_bytes(1, &mb).expect("exact").unpack(), matches);
    assert!(MatchColumns::from_le_bytes(1, &mb[..mb.len() - 4]).is_none());

    let retries = vec![RetryWorld {
        base_delay_ms: u32::MAX,
        max_retries: 0,
        max_delay_ms: 0x8000_0000,
        jitter_pct: 100,
        succeeded: 1,
        exhausted: u32::MAX,
        seed: u64::MAX,
        total_attempts: 0,
        total_latency_ms: 0x0123_4567_89AB_CDEF,
    }];
    let rc = RetryColumns::pack(&retries);
    assert_eq!(rc.unpack(), retries);
    let rb = rc.to_le_bytes();
    assert_eq!(RetryColumns::from_le_bytes(1, &rb).expect("exact").unpack(), retries);
    assert!(RetryColumns::from_le_bytes(1, &rb[..rb.len() - 1]).is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn dispatch_compiled_fork_metal_enforces_slot_limit_input_checks_and_zero_count_validation() {
    let rt = metal_bin();
    assert!(rt.is_file(), "slime_gpu_metal missing at {}", rt.display());

    let mut bundle = compile_gpu_module(
        &build_startup_probe_module(),
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("compile startup probe");

    // 1) Over 30 Metal buffer slots (29 inputs + out + count = 31 > 30) must fail closed.
    bundle.manifest.entry_points[0].pointwise = Some(PointwiseDispatch {
        width: 64,
        inputs: (0..29).map(|i| format!("in_{i}")).collect(),
        output: "out".into(),
        count: "cnt".into(),
    });
    let dummy = [0u8; 4];
    let refs29: Vec<&[u8]> = vec![&dummy; 29];
    let err = dispatch_compiled_fork_metal(&rt, &bundle, &refs29, 1, 4, MetalMathMode::Safe)
        .expect_err("31 buffer slots must be rejected");
    assert_eq!(err.kind, GpuErrorKind::Validation, "{err:?}");

    // 2) Input count mismatch must fail closed.
    let err = dispatch_compiled_fork_metal(&rt, &bundle, &[&dummy], 1, 4, MetalMathMode::Safe)
        .expect_err("mismatched input arity must be rejected");
    assert_eq!(err.kind, GpuErrorKind::Validation, "{err:?}");

    // 3) Valid minimal MSL kernel with count == 0 succeeds with empty output.
    bundle.manifest.entry_points[0].msl_name = "k_id".into();
    bundle.manifest.entry_points[0].pointwise = Some(PointwiseDispatch {
        width: 64,
        inputs: vec!["in_0".into()],
        output: "out".into(),
        count: "cnt".into(),
    });
    bundle.shaders.msl = r#"#include <metal_stdlib>
using namespace metal;
kernel void k_id(
    device const uint *a [[buffer(0)]],
    device uint *out [[buffer(1)]],
    constant uint4 *cnt [[buffer(2)]],
    uint gid [[thread_position_in_grid]]
) {
    if (gid < cnt[0].x) out[gid] = a[gid];
}"#
    .into();
    let zero_run = dispatch_compiled_fork_metal(&rt, &bundle, &[&[]], 0, 0, MetalMathMode::Safe)
        .expect("count=0 valid kernel should compile and return empty");
    assert_eq!(zero_run.count, 0);
    assert!(zero_run.output_bytes.is_empty());

    // 4) count > 0 with empty input buffer must fail closed.
    let err = dispatch_compiled_fork_metal(&rt, &bundle, &[&[]], 1, 4, MetalMathMode::Safe)
        .expect_err("empty input buffer for count=1 must be rejected");
    assert_eq!(err.kind, GpuErrorKind::Validation, "{err:?}");

    // 5) count == 0 with corrupted MSL MUST still fail compilation (no silent bypass).
    let mut bad = bundle;
    bad.shaders.msl = "kernel void k_id( THIS IS NOT VALID MSL".into();
    assert!(
        dispatch_compiled_fork_metal(&rt, &bad, &[&[]], 0, 0, MetalMathMode::Safe).is_err(),
        "count=0 must still compile and reject broken MSL"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn metal_safe_pragma_preserves_edge_floats_and_fma_non_contraction() {
    let rt = metal_bin();
    assert!(rt.is_file(), "slime_gpu_metal missing at {}", rt.display());

    // Extract fdiv_exact and fsqrt_exact directly from PHYSICS_MSL_NATIVE_F32_SOURCE so we
    // exercise the exact shipped MSL helpers on edge IEEE-754 inputs.
    let start = PHYSICS_MSL_NATIVE_F32_SOURCE
        .find("static inline float fdiv_exact")
        .expect("fdiv_exact");
    let end = PHYSICS_MSL_NATIVE_F32_SOURCE
        .find("kernel void slime_forks_physics_native_f32")
        .expect("kernel marker");
    let helpers = &PHYSICS_MSL_NATIVE_F32_SOURCE[start..end];

    let a_vals: [f32; 8] = [
        -0.0,
        1.0,
        f32::from_bits(1), // smallest subnormal
        1.0 + f32::EPSILON,
        f32::INFINITY,
        -1.0,
        3.0,
        1.0e-38,
    ];
    let b_vals: [f32; 8] = [
        1.0,
        -0.0,
        2.0,
        1.0 + f32::EPSILON,
        2.0,
        1.0,
        f32::from_bits(1),
        f32::from_bits(0x0000_0003),
    ];
    let c_vals: [f32; 8] = [
        0.0,
        0.0,
        0.0,
        -(1.0 + 2.0 * f32::EPSILON),
        0.0,
        0.0,
        0.0,
        0.0,
    ];
    // Sanity check lane 3 truly separates contracted FMA from non-contracted mul+add.
    assert_ne!(
        a_vals[3].mul_add(b_vals[3], c_vals[3]).to_bits(),
        (a_vals[3] * b_vals[3] + c_vals[3]).to_bits(),
        "lane 3 must be FMA-sensitive"
    );

    let kernel = format!(
        r#"#pragma clang fp contract(off)
#include <metal_stdlib>
using namespace metal;
{helpers}
kernel void edge_check(
    device const float *a [[buffer(0)]],
    device const float *b [[buffer(1)]],
    device const float *c [[buffer(2)]],
    device uint *out [[buffer(3)]],
    uint gid [[thread_position_in_grid]]
) {{
    if (gid >= 8u) return;
    float mac = a[gid] * b[gid] + c[gid];
    float q = fdiv_exact(a[gid], b[gid]);
    float r = fsqrt_exact(a[gid]);
    out[gid * 3u] = as_type<uint>(mac);
    out[gid * 3u + 1u] = as_type<uint>(q);
    out[gid * 3u + 2u] = as_type<uint>(r);
}}"#
    );

    let mut driver = NativeGpuDriver::spawn(&rt).expect("spawn metal");
    driver.set_math_mode("safe").expect("safe mode");
    driver
        .compile_pipeline(1, "edge_check", [8, 1, 1], kernel.as_bytes())
        .expect("compile edge_check");

    let usage = BufferUsage::STORAGE
        .union(BufferUsage::COPY_DST)
        .union(BufferUsage::COPY_SRC);
    let to_bytes = |xs: &[f32]| -> Vec<u8> { xs.iter().flat_map(|x| x.to_le_bytes()).collect() };
    for (id, xs) in [(1u32, &a_vals), (2, &b_vals), (3, &c_vals)] {
        let bs = to_bytes(xs);
        driver
            .alloc_buffer(
                id,
                &BufferDesc {
                    label: format!("in_{id}"),
                    byte_size: bs.len() as u64,
                    usage,
                    memory: MemoryKind::DeviceLocal,
                },
            )
            .expect("alloc in");
        driver.write_buffer(id, 0, &bs).expect("write in");
    }
    let out_bytes_len = 8u64 * 3 * 4;
    driver
        .alloc_buffer(
            4,
            &BufferDesc {
                label: "out".into(),
                byte_size: out_bytes_len,
                usage,
                memory: MemoryKind::DeviceLocal,
            },
        )
        .expect("alloc out");
    driver
        .submit_dispatch(
            QueueId(0),
            1,
            DispatchMode::Direct([1, 1, 1]),
            &[(1, 0), (2, 0), (3, 0), (4, 0)],
            &[],
            true,
            false,
        )
        .expect("dispatch edge_check");
    let raw = driver.read_buffer(4, 0, out_bytes_len).expect("read out");
    let mut mismatches = Vec::new();
    for i in 0..8 {
        let word = |k: usize| {
            let off = (i * 3 + k) * 4;
            u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
        };
        let want_mac = (a_vals[i] * b_vals[i] + c_vals[i]).to_bits();
        let want_div = (a_vals[i] / b_vals[i]).to_bits();
        let want_sqrt = a_vals[i].sqrt().to_bits();
        let got_mac = word(0);
        let got_div = word(1);
        let got_sqrt = word(2);
        // Verified against macOS 27.3.1 SDK `Metal.framework/Headers/MTLLibrary.h`:
        // `MTLCompileOptions` exposes only `MTLMathMode{Safe,Relaxed,Fast}` and no
        // denorm-preserving flag. `MetalMathMode::Safe` + `#pragma clang fp contract(off)`
        // guarantees non-contracted `a * b + c` (lane 3) and exact normal/edge ops, while
        // disclosing hardware FTZ on subnormal raw `float` `+`/`-`/`*` (lanes 2 and 6).
        // `fdiv_exact`/`fsqrt_exact` remain bit-exact on all 8 lanes including subnormals;
        // pure-`u32` `PHYSICS_MSL_SOURCE` is the subnormal-exact mode.
        if i == 2 || i == 6 {
            assert_eq!(
                got_mac, 0x0000_0000,
                "lane {i} mac expected documented Apple GPU subnormal FTZ"
            );
        } else if got_mac != want_mac {
            mismatches.push(format!("lane {i} mac: got=0x{got_mac:08x} want=0x{want_mac:08x}"));
        }
        if got_div != want_div {
            mismatches.push(format!("lane {i} div: got=0x{got_div:08x} want=0x{want_div:08x}"));
        }
        let sqrt_ok = if f32::from_bits(want_sqrt).is_nan() {
            f32::from_bits(got_sqrt).is_nan()
        } else {
            got_sqrt == want_sqrt
        };
        if !sqrt_ok {
            mismatches.push(format!("lane {i} sqrt: got=0x{got_sqrt:08x} want=0x{want_sqrt:08x}"));
        }
    }
    assert!(mismatches.is_empty(), "Metal Safe mismatches:\n{}", mismatches.join("\n"));
}
