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

    // 1. Explicit error propagation (zero silent CPU fallback) on invalid shader.
    let small = build_physics_forks(4, false);
    assert!(
        run_physics_metal_gpu(&rt, &small, 1, "bad_entry", "kernel void x() { BROKEN }").is_err(),
        "invalid MSL must fail without CPU fallback"
    );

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
