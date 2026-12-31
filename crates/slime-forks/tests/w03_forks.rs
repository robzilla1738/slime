//! Comprehensive W03 verification suite:
//! - Effect-isolation purity guard (negative controls for all 7 host capabilities)
//! - Columnar SoA pack/unpack round-trip (exact IEEE-754 bit patterns)
//! - Dynamic path grouping (`sorted` vs `interleaved`) + bounce-bound skips
//! - FMA mutant negative control (CPU and Metal GPU)
//! - All four domains (Physics, Shop prices, Game match, Retry policy) with 1,000/1,000 pull-out
//! - Physical Apple Metal GPU execution (`1,000`, `10,000`, `100,000` physics worlds) vs 1-core scalar
//! - Explicit GPU error propagation (no silent CPU fallback)

use std::path::PathBuf;
use std::time::Instant;

use slime_forks::{
    build_match_forks, build_physics_forks, build_retry_forks, build_shop_forks, ensure_pure_fork,
    hash_physics_batch, run_domain_parallel, run_physics_metal_gpu, run_physics_packed_cpu,
    run_physics_parallel_cpu, run_physics_scalar, select_best_fork, step_match_world,
    step_physics_world_fma_mutant, step_physics_world_scalar, step_retry_world, step_shop_world,
    verify_domain_pullout, verify_physics_pullout, HostEffect, PhysicsColumns,
    DEFAULT_PHYSICS_TICKS, PHYSICS_MSL_FMA_MUTANT, PHYSICS_MSL_SOURCE,
};

fn metal_runtime_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_GPU_METAL") {
        let path = PathBuf::from(p);
        if path.exists() {
            return Some(path);
        }
    }
    let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.slime-local/targets/W03/rt-gpu/slime_gpu_metal");
    if fallback.exists() {
        return Some(fallback);
    }
    None
}

#[test]
fn purity_guard_rejects_every_external_effect() {
    assert!(ensure_pure_fork(&[]).is_ok());
    for eff in [
        HostEffect::Fs,
        HostEffect::Net,
        HostEffect::Db,
        HostEffect::Clock,
        HostEffect::Stdio,
        HostEffect::Process,
        HostEffect::OsRng,
    ] {
        let err = ensure_pure_fork(&[eff]).expect_err("effectful fork must be rejected");
        assert_eq!(err.effect, eff);
        assert!(err.to_string().contains("E_FORK_EFFECT"));
    }
}

#[test]
fn physics_columns_roundtrip_and_fma_mutant_diverges() {
    let init = build_physics_forks(1000, false);
    let cols = PhysicsColumns::pack(&init);
    let back = cols.unpack();
    assert_eq!(hash_physics_batch(&init), hash_physics_batch(&back));
    let bytes = cols.to_le_bytes();
    assert!(PhysicsColumns::from_le_bytes(1000, &bytes[..bytes.len() - 4]).is_none());
    let decoded = PhysicsColumns::from_le_bytes(1000, &bytes).expect("valid LE bytes");
    assert_eq!(hash_physics_batch(&init), hash_physics_batch(&decoded.unpack()));

    // Failing control: FMA mutant MUST diverge from exact scalar reference.
    let mut scalar_w = init[0];
    let mut mutant_w = init[0];
    step_physics_world_scalar(&mut scalar_w, DEFAULT_PHYSICS_TICKS);
    step_physics_world_fma_mutant(&mut mutant_w, DEFAULT_PHYSICS_TICKS);
    let (mismatches, _) = scalar_w.diff_bits(&mutant_w);
    assert!(mismatches > 0, "FMA mutant unexpectedly matched scalar");
}

#[test]
fn physics_grouping_and_1000_pullout_match_bit_exact() {
    let sorted_init = build_physics_forks(1000, false);
    let inter_init = build_physics_forks(1000, true);

    let (packed_sorted, stats_sorted) =
        run_physics_packed_cpu(&sorted_init, DEFAULT_PHYSICS_TICKS, true);
    let (packed_inter_ungrouped, stats_inter_ug) =
        run_physics_packed_cpu(&inter_init, DEFAULT_PHYSICS_TICKS, false);
    let (packed_inter_grouped, stats_inter_g) =
        run_physics_packed_cpu(&inter_init, DEFAULT_PHYSICS_TICKS, true);

    // Every single copy (1,000/1,000) pulled out and run alone matches bit-for-bit!
    assert_eq!(
        verify_physics_pullout(&sorted_init, &packed_sorted, DEFAULT_PHYSICS_TICKS, 1000, 11),
        Ok(1000)
    );
    assert_eq!(
        verify_physics_pullout(
            &inter_init,
            &packed_inter_ungrouped,
            DEFAULT_PHYSICS_TICKS,
            1000,
            22
        ),
        Ok(1000)
    );
    assert_eq!(
        verify_physics_pullout(
            &inter_init,
            &packed_inter_grouped,
            DEFAULT_PHYSICS_TICKS,
            1000,
            33
        ),
        Ok(1000)
    );
    // Grouping preserves original fork indices identically!
    assert_eq!(
        hash_physics_batch(&packed_inter_ungrouped),
        hash_physics_batch(&packed_inter_grouped)
    );
    // Interleaved fork builder must be a bijection for every even and odd count.
    for c in 0..=17 {
        let mut sorted_gx: Vec<u32> = build_physics_forks(c, false)
            .into_iter()
            .map(|w| w.gravity_x.to_bits())
            .collect();
        let mut inter_gx: Vec<u32> = build_physics_forks(c, true)
            .into_iter()
            .map(|w| w.gravity_x.to_bits())
            .collect();
        sorted_gx.sort_unstable();
        inter_gx.sort_unstable();
        assert_eq!(inter_gx, sorted_gx, "interleaved bijection broken for count={c}");
    }
    // Grouping interleaved paths reduces active pair vectors (E07 insight + bounce skip).
    assert!(
        stats_inter_g.pair_vectors_active < stats_inter_ug.pair_vectors_active,
        "expected grouping to reduce active pair vectors ({} vs {})",
        stats_inter_g.pair_vectors_active,
        stats_inter_ug.pair_vectors_active
    );
    assert!(stats_sorted.bounce_vectors_skipped > 0);
    println!(
        "grouping_stats sorted_active_pairs={} inter_ungrouped_active_pairs={} inter_grouped_active_pairs={} bounce_skipped={} group_us={}",
        stats_sorted.pair_vectors_active,
        stats_inter_ug.pair_vectors_active,
        stats_inter_g.pair_vectors_active,
        stats_sorted.bounce_vectors_skipped,
        stats_inter_g.grouping_ns / 1000
    );

    // Multi-core CPU matches bit-exact too.
    let par = run_physics_parallel_cpu(&inter_init, DEFAULT_PHYSICS_TICKS, 4);
    assert_eq!(hash_physics_batch(&par), hash_physics_batch(&packed_inter_grouped));
}

#[test]
fn shop_match_and_retry_domains_1000_pullout_exact() {
    let n = 10_000;
    let shop_in = build_shop_forks(n);
    let shop_out = run_domain_parallel(&shop_in, 60, 4, step_shop_world);
    assert_eq!(
        verify_domain_pullout(&shop_in, &shop_out, 60, 1000, 101, step_shop_world),
        Ok(1000)
    );
    let best_shop = select_best_fork(&shop_out, |w| w.profit_cents).expect("best shop");
    assert!(shop_out[best_shop].profit_cents > shop_out[0].profit_cents);

    let match_in = build_match_forks(n);
    let match_out = run_domain_parallel(&match_in, 120, 4, step_match_world);
    assert_eq!(
        verify_domain_pullout(&match_in, &match_out, 120, 1000, 202, step_match_world),
        Ok(1000)
    );
    let best_match =
        select_best_fork(&match_out, |w| i64::from(w.score[0])).expect("best match");
    assert!(match_out[best_match].contacts > 0);

    let retry_in = build_retry_forks(n);
    let retry_out = run_domain_parallel(&retry_in, 80, 4, step_retry_world);
    assert_eq!(
        verify_domain_pullout(&retry_in, &retry_out, 80, 1000, 303, step_retry_world),
        Ok(1000)
    );
    let best_retry = select_best_fork(&retry_out, |w| {
        i64::from(w.succeeded) * 1000 - (w.total_attempts as i64)
    })
    .expect("best retry");
    println!(
        "domains_ok n={n} best_shop_price={}c best_shop_profit={}c best_match={} best_retry_base={}ms best_retry_max={} ok={}",
        shop_out[best_shop].price_cents,
        shop_out[best_shop].profit_cents,
        best_match,
        retry_out[best_retry].base_delay_ms,
        retry_out[best_retry].max_retries,
        retry_out[best_retry].succeeded
    );
}

#[test]
fn metal_gpu_10k_futures_parity_and_error_handling() {
    let Some(rt) = metal_runtime_path() else {
        eprintln!("SKIP metal_gpu_10k_futures_parity_and_error_handling: slime_gpu_metal absent");
        return;
    };

    // 1. Explicit error propagation (zero silent CPU fallback) on invalid shader
    //    (both non-empty and empty batches).
    let small = build_physics_forks(4, false);
    assert!(
        run_physics_metal_gpu(&rt, &small, 1, "bad_entry", "kernel void x() { BROKEN }").is_err(),
        "invalid MSL must fail without CPU fallback"
    );
    assert!(
        run_physics_metal_gpu(&rt, &[], 1, "bad_entry", "kernel void x() { BROKEN }").is_err(),
        "invalid MSL must fail even for empty batch"
    );

    // 1b. Subnormal inv_mass collision parity end-to-end on real Metal GPU.
    let mut sub_world = build_physics_forks(1, false)[0];
    sub_world.bodies[0].px = 1.25;
    sub_world.bodies[0].py = 0.0;
    sub_world.bodies[0].vx = 0.0;
    sub_world.bodies[0].vy = 0.0;
    sub_world.bodies[0].radius = 1.0;
    sub_world.bodies[0].inv_mass = f32::from_bits(0x0000_0001);
    sub_world.bodies[1].px = 2.0;
    sub_world.bodies[1].py = 0.0;
    sub_world.bodies[1].vx = 0.0;
    sub_world.bodies[1].vy = 0.0;
    sub_world.bodies[1].radius = 1.0;
    sub_world.bodies[1].inv_mass = 0.0;
    let sub_cpu = run_physics_scalar(&[sub_world], 1);
    let sub_gpu = run_physics_metal_gpu(
        &rt,
        &[sub_world],
        1,
        "slime_forks_physics",
        PHYSICS_MSL_SOURCE,
    )
    .expect("subnormal Metal GPU run");
    let (sub_mismatches, sub_first) = sub_cpu[0].diff_bits(&sub_gpu.worlds[0]);
    assert_eq!(
        sub_mismatches, 0,
        "subnormal collision diverged on GPU: {sub_mismatches} fields, first={sub_first:?}"
    );

    // 1c. NaN-producing collision (inv_mass = +Inf vs static 0.0) parity across
    //     scalar, packed CPU, parallel CPU, and Metal GPU.
    let mut inf_world = sub_world;
    inf_world.bodies[0].inv_mass = f32::INFINITY;
    let inf_batch = vec![inf_world];
    let inf_scalar = run_physics_scalar(&inf_batch, 2);
    let (inf_packed, _) = run_physics_packed_cpu(&inf_batch, 2, true);
    let inf_par = run_physics_parallel_cpu(&inf_batch, 2, 2);
    let inf_gpu = run_physics_metal_gpu(
        &rt,
        &inf_batch,
        2,
        "slime_forks_physics",
        PHYSICS_MSL_SOURCE,
    )
    .expect("inf/NaN Metal GPU run");
    assert_eq!(inf_scalar[0].diff_bits(&inf_packed[0]).0, 0, "scalar vs packed NaN mismatch");
    assert_eq!(inf_scalar[0].diff_bits(&inf_par[0]).0, 0, "scalar vs parallel NaN mismatch");
    assert_eq!(inf_scalar[0].diff_bits(&inf_gpu.worlds[0]).0, 0, "scalar vs GPU NaN mismatch");

    // 2. FMA-mutant shader negative control on real Metal GPU.
    let mut_run = run_physics_metal_gpu(
        &rt,
        &small,
        DEFAULT_PHYSICS_TICKS,
        "slime_forks_physics_mutant",
        PHYSICS_MSL_FMA_MUTANT,
    )
    .expect("mutant shader compiles");
    let scalar_small = run_physics_scalar(&small, DEFAULT_PHYSICS_TICKS);
    let (mut_mismatches, _) = scalar_small[0].diff_bits(&mut_run.worlds[0]);
    assert!(mut_mismatches > 0, "GPU FMA mutant must diverge from scalar");

    // 3. 10,000 physics worlds: 1-core scalar baseline vs physical Metal GPU!
    let n = 10_000;
    let init = build_physics_forks(n, false);
    let t_sc = Instant::now();
    let scalar_out = run_physics_scalar(&init, DEFAULT_PHYSICS_TICKS);
    let scalar_ms = t_sc.elapsed().as_secs_f64() * 1000.0;

    let t_pk = Instant::now();
    let (packed_out, _) = run_physics_packed_cpu(&init, DEFAULT_PHYSICS_TICKS, true);
    let packed_cpu_ms = t_pk.elapsed().as_secs_f64() * 1000.0;

    let t_par = Instant::now();
    let par_out = run_physics_parallel_cpu(&init, DEFAULT_PHYSICS_TICKS, 8);
    let par_cpu_ms = t_par.elapsed().as_secs_f64() * 1000.0;

    let gpu_run = run_physics_metal_gpu(
        &rt,
        &init,
        DEFAULT_PHYSICS_TICKS,
        "slime_forks_physics",
        PHYSICS_MSL_SOURCE,
    )
    .expect("Metal GPU run");

    let gpu_kernel_ms = gpu_run.gpu_kernel_ns.unwrap_or(0) as f64 / 1_000_000.0;
    let gpu_wall_ms = gpu_run.total_wall_ns as f64 / 1_000_000.0;

    let mut mismatch_worlds = 0usize;
    let mut mismatch_fields = 0usize;
    let mut first_diff = None;
    for i in 0..n {
        let (m, f) = scalar_out[i].diff_bits(&gpu_run.worlds[i]);
        if m > 0 {
            mismatch_worlds += 1;
            mismatch_fields += m;
            if first_diff.is_none() {
                first_diff = Some((i, f));
            }
        }
    }

    println!(
        "metal_10k device={} arch={} scalar_ms={scalar_ms:.2} packed_cpu_ms={packed_cpu_ms:.2} par8_cpu_ms={par_cpu_ms:.2} gpu_kernel_ms={gpu_kernel_ms:.3} gpu_wall_ms={gpu_wall_ms:.3} speedup_kernel={:.2}x speedup_wall={:.2}x transfer_bytes={} mismatch_worlds={mismatch_worlds} mismatch_fields={mismatch_fields} first_diff={first_diff:?}",
        gpu_run.device.device_name,
        gpu_run.device.architecture,
        scalar_ms / gpu_kernel_ms.max(0.001),
        scalar_ms / gpu_wall_ms.max(0.001),
        gpu_run.transfer_bytes
    );

    // 1,000/1,000 random pull-outs on CPU packed & parallel must match bit-exact.
    assert_eq!(
        hash_physics_batch(&scalar_out),
        hash_physics_batch(&packed_out)
    );
    assert_eq!(hash_physics_batch(&scalar_out), hash_physics_batch(&par_out));
    assert_eq!(
        mismatch_worlds, 0,
        "Metal GPU diverged from scalar: {mismatch_worlds}/{n} worlds, {mismatch_fields} fields, first={first_diff:?}"
    );
    assert_eq!(
        verify_physics_pullout(&init, &gpu_run.worlds, DEFAULT_PHYSICS_TICKS, 1000, 777),
        Ok(1000)
    );

    // 4. Stretch check: 100,000 copies on physical Metal GPU!
    let n100k = 100_000;
    let init100k = build_physics_forks(n100k, false);
    let gpu100k = run_physics_metal_gpu(
        &rt,
        &init100k,
        DEFAULT_PHYSICS_TICKS,
        "slime_forks_physics",
        PHYSICS_MSL_SOURCE,
    )
    .expect("Metal 100k GPU run");
    assert_eq!(
        verify_physics_pullout(&init100k, &gpu100k.worlds, DEFAULT_PHYSICS_TICKS, 100, 888),
        Ok(100)
    );
    println!(
        "metal_100k gpu_kernel_ms={:.3} gpu_wall_ms={:.3} transfer_bytes={}",
        gpu100k.gpu_kernel_ns.unwrap_or(0) as f64 / 1_000_000.0,
        gpu100k.total_wall_ns as f64 / 1_000_000.0,
        gpu100k.transfer_bytes
    );
}

#[test]
fn metal_ieee_helpers_corner_matrix_exact() {
    use slime_gpu::{
        BufferDesc, BufferUsage, DispatchMode, GpuBackendDriver, MemoryKind, NativeGpuDriver,
        QueueId,
    };

    let Some(rt) = metal_runtime_path() else {
        eprintln!("SKIP metal_ieee_helpers_corner_matrix_exact: slime_gpu_metal absent");
        return;
    };

    // Reuse the exact shipped helper definitions from PHYSICS_MSL_SOURCE.
    let helpers = PHYSICS_MSL_SOURCE
        .split("kernel void slime_forks_physics(")
        .next()
        .expect("PHYSICS_MSL_SOURCE header");
    assert!(
        !helpers.contains("as_type<float>"),
        "PHYSICS_MSL_SOURCE helpers must not escape to native float ops"
    );
    let msl = format!(
        r#"{helpers}
kernel void test_ieee_matrix(
    device const uint *vals [[buffer(0)]],
    device uint *out [[buffer(1)]],
    constant uint4 *params [[buffer(2)]],
    uint gid [[thread_position_in_grid]]
) {{
    uint n = params[0].x;
    uint total = n * n;
    if (gid >= total) return;
    uint a = vals[gid / n];
    uint b = vals[gid % n];
    uint base = gid * 9u;
    out[base + 0u] = fadd_rn(a, b);
    out[base + 1u] = fsub_rn(a, b);
    out[base + 2u] = fmul_rn(a, b);
    out[base + 3u] = fdiv_rn(a, b);
    out[base + 4u] = fsqrt_rn(a);
    out[base + 5u] = fgt(a, b) ? 1u : 0u;
    out[base + 6u] = flt(a, b) ? 1u : 0u;
    out[base + 7u] = fle(a, b) ? 1u : 0u;
    out[base + 8u] = fge(a, b) ? 1u : 0u;
}}
"#
    );

    let vals: Vec<u32> = vec![
        0x0000_0000, 0x8000_0000, // +0.0, -0.0
        0x0000_0001, 0x8000_0001, // ±min subnormal
        0x0000_0002, 0x8000_0002,
        0x007f_ffff, 0x807f_ffff, // ±max subnormal
        0x0080_0000, 0x8080_0000, // ±min normal
        0x0080_0001, 0x8080_0001,
        0x3e80_0000, 0xbe80_0000, // ±0.25
        0x3f00_0000, 0xbf00_0000, // ±0.5
        0x3f80_0000, 0xbf80_0000, // ±1.0
        0x3f80_0001, 0xbf80_0001, // ±(1+ulp)
        0x4000_0000, 0xc000_0000, // ±2.0
        0x4040_0000, 0xc040_0000, // ±3.0
        0x7f00_0000, 0xff00_0000, // ±2^127
        0x7f7f_ffff, 0xff7f_ffff, // ±f32::MAX
        0x7f7f_fffe, 0xff7f_fffe,
        0x7f80_0000, 0xff80_0000, // ±Inf
        0x7fc0_0000, 0xffc0_0000, // ±qNaN
        0x7f80_0001, 0xff80_0001, // ±sNaN
        0x3c88_8889, 0x3f7e_b852, // DT, DAMP
        0xc11c_cccd, 0x3380_0000, // GRAVITY_Y, 2^-24
        0x4b80_0000, 0x4b7f_ffff, // 2^24, 2^24 - 1
        0x2f80_0000,              // 2^-32
    ];
    let n = vals.len();
    let total = n * n;
    let in_bytes: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
    let out_size = (total * 9 * 4) as u64;
    let mut params = [0u8; 16];
    params[0..4].copy_from_slice(&(n as u32).to_le_bytes());

    let mut driver = NativeGpuDriver::spawn(&rt).expect("spawn Metal driver");
    let usage = BufferUsage::STORAGE.union(BufferUsage::COPY_DST).union(BufferUsage::COPY_SRC);
    driver
        .alloc_buffer(1, &BufferDesc { label: "v".into(), byte_size: in_bytes.len() as u64, usage, memory: MemoryKind::DeviceLocal })
        .expect("alloc in");
    driver
        .alloc_buffer(2, &BufferDesc { label: "o".into(), byte_size: out_size, usage, memory: MemoryKind::DeviceLocal })
        .expect("alloc out");
    driver
        .alloc_buffer(3, &BufferDesc { label: "p".into(), byte_size: 16, usage: BufferUsage::UNIFORM.union(BufferUsage::COPY_DST), memory: MemoryKind::DeviceLocal })
        .expect("alloc params");
    driver
        .compile_pipeline(1, "test_ieee_matrix", [64, 1, 1], msl.as_bytes())
        .expect("compile ieee matrix shader");
    driver.write_buffer(1, 0, &in_bytes).expect("write in");
    driver.write_buffer(3, 0, &params).expect("write params");
    let groups = (total as u32).div_ceil(64);
    driver
        .submit_dispatch(QueueId(0), 1, DispatchMode::Direct([groups, 1, 1]), &[(1, 0), (2, 0), (3, 0)], &[], true, false)
        .expect("dispatch");
    let raw = driver.read_buffer(2, 0, out_size).expect("read out");
    let _ = driver.release_buffer(1);
    let _ = driver.release_buffer(2);
    let _ = driver.release_buffer(3);

    let mut mismatches = 0usize;
    let mut first = None;
    for i in 0..n {
        for j in 0..n {
            let ab = vals[i];
            let bb = vals[j];
            let a = f32::from_bits(ab);
            let b = f32::from_bits(bb);
            let gid = i * n + j;
            let expected: [(&str, u32, bool); 9] = [
                ("fadd", (a + b).to_bits(), (a + b).is_nan()),
                ("fsub", (a - b).to_bits(), (a - b).is_nan()),
                ("fmul", (a * b).to_bits(), (a * b).is_nan()),
                ("fdiv", (a / b).to_bits(), (a / b).is_nan()),
                ("fsqrt", a.sqrt().to_bits(), a.sqrt().is_nan()),
                ("fgt", u32::from(a > b), false),
                ("flt", u32::from(a < b), false),
                ("fle", u32::from(a <= b), false),
                ("fge", u32::from(a >= b), false),
            ];
            for (k, (op, exp_bits, exp_nan)) in expected.into_iter().enumerate() {
                let off = (gid * 9 + k) * 4;
                let got_bits = u32::from_le_bytes(raw[off..off + 4].try_into().expect("4-byte word"));
                let ok = if exp_nan {
                    f32::from_bits(got_bits).is_nan()
                } else {
                    got_bits == exp_bits
                };
                if !ok {
                    mismatches += 1;
                    if first.is_none() {
                        first = Some((op, format!("{ab:#010x}"), format!("{bb:#010x}"), format!("{exp_bits:#010x}"), format!("{got_bits:#010x}")));
                    }
                }
            }
        }
    }
    assert_eq!(mismatches, 0, "IEEE matrix mismatches={mismatches}, first={first:?}");
    println!("metal_ieee_matrix n={n} pairs={total} ops={} mismatches=0", total * 9);
}
