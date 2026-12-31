//! Independent blind adversarial review tests for `slime-forks` (W03).

use std::collections::HashSet;
use std::path::PathBuf;

use slime_forks::{
    build_base_physics_world, build_match_forks, build_physics_forks, build_retry_forks,
    build_shop_forks, ensure_pure_fork, hash_physics_batch, run_domain_parallel,
    run_physics_metal_gpu, run_physics_packed_cpu, run_physics_parallel_cpu, run_physics_scalar,
    select_best_fork, step_match_world, step_physics_world_fma_mutant, step_physics_world_scalar,
    step_retry_world, step_shop_world, verify_domain_pullout, verify_physics_pullout,
    ForkPermutation, HostEffect, MatchWorld, PhysicsColumns, PhysicsWorld, RetryWorld, ShopWorld,
    BODIES_PER_WORLD, PHYSICS_MSL_FMA_MUTANT, PHYSICS_MSL_SOURCE, PHYSICS_WORDS_PER_WORLD,
};
use slime_gpu::{
    BufferDesc, BufferUsage, DispatchMode, GpuBackendDriver, MemoryKind, NativeGpuDriver, QueueId,
};

fn metal_runtime_path() -> Option<PathBuf> {
    std::env::var_os("SLIME_GPU_METAL").map(PathBuf::from)
}

fn sortable_f32_key(v: f32) -> u32 {
    let bits = v.to_bits();
    if (bits & 0x8000_0000) != 0 {
        !bits
    } else {
        bits ^ 0x8000_0000
    }
}

fn assert_world_bits_eq(label: &str, idx: usize, a: &PhysicsWorld, b: &PhysicsWorld) {
    let (mismatches, first) = a.diff_bits(b);
    assert_eq!(
        mismatches, 0,
        "{label} world {idx} diverged ({mismatches} fields), first={first:?}"
    );
}

fn make_edge_physics_worlds() -> Vec<PhysicsWorld> {
    let base = build_base_physics_world();
    let mut out = Vec::new();

    // 0: negative zero gravity_x and signed zero velocities/positions
    let mut w0 = base;
    w0.gravity_x = -0.0_f32;
    w0.bodies[0].vx = -0.0_f32;
    w0.bodies[0].vy = -0.0_f32;
    w0.bodies[1].px = -0.0_f32;
    w0.bodies[1].py = 0.0_f32;
    out.push(w0);

    // 1: positive zero gravity_x counterpart
    let mut w1 = w0;
    w1.gravity_x = 0.0_f32;
    out.push(w1);

    // 2: exact coincident dynamic bodies (dist_sq == 0.0 branch)
    let mut w2 = base;
    w2.bodies[0].px = 1.25;
    w2.bodies[0].py = -0.5;
    w2.bodies[0].vx = 2.0;
    w2.bodies[0].vy = -1.0;
    w2.bodies[0].inv_mass = 1.5;
    w2.bodies[0].radius = 1.0;
    w2.bodies[1].px = 1.25;
    w2.bodies[1].py = -0.5;
    w2.bodies[1].vx = -3.0;
    w2.bodies[1].vy = 0.5;
    w2.bodies[1].inv_mass = 0.5;
    w2.bodies[1].radius = 1.0;
    out.push(w2);

    // 3: all static bodies (inv_mass == 0.0)
    let mut w3 = base;
    for b in &mut w3.bodies {
        b.inv_mass = 0.0;
    }
    out.push(w3);

    // 4: negative inv_mass, zero radius, out-of-range restitution
    let mut w4 = base;
    w4.bodies[0].inv_mass = -1.0;
    w4.bodies[1].radius = 0.0;
    w4.bodies[2].restitution = -0.5;
    w4.bodies[3].restitution = 2.5;
    w4.bodies[4].inv_mass = 0.0;
    out.push(w4);

    // 5: exact wall boundary grazing (px - r == -8.0, py + r == +8.0)
    let mut w5 = base;
    w5.gravity_x = 0.0;
    w5.bodies[0].px = -7.0;
    w5.bodies[0].radius = 1.0;
    w5.bodies[0].vx = 0.0;
    w5.bodies[0].py = 7.0;
    w5.bodies[0].vy = 0.0;
    out.push(w5);

    // 6: subnormal positions, velocities, radii, and gravity
    let mut w6 = base;
    w6.gravity_x = f32::from_bits(0x0000_0001);
    w6.bodies[0].px = f32::from_bits(0x007f_ffff);
    w6.bodies[0].py = f32::from_bits(0x8000_0001);
    w6.bodies[0].vx = f32::from_bits(0x0000_0003);
    w6.bodies[0].vy = f32::from_bits(0x0080_0000);
    w6.bodies[0].inv_mass = 1.0;
    w6.bodies[0].restitution = f32::from_bits(0x007f_ffff);
    out.push(w6);

    // 7: extreme velocities causing wall clamp + huge collision dist_sq overflow to Inf
    let mut w7 = base;
    w7.gravity_x = 1e20_f32;
    w7.bodies[0].px = -1e20_f32;
    w7.bodies[0].py = 1e20_f32;
    w7.bodies[0].vx = -1e37_f32;
    w7.bodies[0].vy = 1e37_f32;
    w7.bodies[1].px = 1e20_f32;
    w7.bodies[1].py = -1e20_f32;
    out.push(w7);

    // 8: restitution = NaN on colliding body
    let mut w8 = w2;
    w8.bodies[0].restitution = f32::NAN;
    w8.bodies[1].restitution = 0.5;
    out.push(w8);

    // 9: Infinity values
    let mut w9 = w3;
    w9.gravity_x = f32::NEG_INFINITY;
    w9.bodies[0].px = f32::INFINITY;
    w9.bodies[0].py = f32::NEG_INFINITY;
    out.push(w9);

    // 10: colliding subnormal inv_mass against static body (triggers fgt(subnormal, 0) & fdiv(0, subnormal))
    let mut w10 = w2;
    w10.bodies[0].inv_mass = f32::from_bits(0x0000_0001);
    w10.bodies[1].inv_mass = 0.0;
    out.push(w10);

    // 11: colliding infinite inv_mass against static body (triggers fmul(0, Inf) and fdiv(Inf, Inf))
    let mut w11 = w2;
    w11.bodies[0].inv_mass = f32::INFINITY;
    w11.bodies[1].inv_mass = 0.0;
    out.push(w11);

    assert_eq!(out.len(), 12);
    out
}

#[test]
fn effect_guard_rejects_every_effect_and_combination() {
    assert_eq!(ensure_pure_fork(&[]), Ok(()));

    let all = [
        HostEffect::Fs,
        HostEffect::Net,
        HostEffect::Db,
        HostEffect::Clock,
        HostEffect::Stdio,
        HostEffect::Process,
        HostEffect::OsRng,
    ];
    let mut labels = HashSet::new();
    for &eff in &all {
        let err = ensure_pure_fork(&[eff]).expect_err("effect must be rejected");
        assert_eq!(err.effect, eff);
        let msg = err.to_string();
        let prefix = format!("E_FORK_EFFECT({}):", eff.label());
        assert!(msg.starts_with(&prefix), "unexpected diagnostic: {msg}");
        assert!(labels.insert(eff.label()), "duplicate label");
    }

    for &a in &all {
        for &b in &all {
            let err = ensure_pure_fork(&[a, b]).expect_err("pair must be rejected");
            assert_eq!(err.effect, a);
        }
    }

    let mut rev = all;
    rev.reverse();
    assert_eq!(
        ensure_pure_fork(&all).expect_err("all must fail").effect,
        HostEffect::Fs
    );
    assert_eq!(
        ensure_pure_fork(&rev).expect_err("rev must fail").effect,
        HostEffect::OsRng
    );
}

#[test]
fn grouping_bijection_stability_and_float_key_order() {
    let empty = ForkPermutation::from_keys::<u32>(&[]);
    assert!(empty.packed_to_orig.is_empty());
    assert_eq!(empty.distinct_buckets, 0);
    assert!(empty.gather::<u32>(&[]).is_empty());
    assert!(empty.scatter::<u32>(&[], 99).is_empty());
    assert_eq!(ForkPermutation::identity(0).distinct_buckets, 0);

    let single = ForkPermutation::from_keys(&[7u32]);
    assert_eq!(single.packed_to_orig, vec![0]);
    assert_eq!(single.distinct_buckets, 1);

    let all_eq = ForkPermutation::from_keys(&[5u32, 5, 5, 5, 5]);
    assert_eq!(all_eq.packed_to_orig, vec![0, 1, 2, 3, 4]);
    assert_eq!(all_eq.distinct_buckets, 1);

    let dup_keys = vec![3u32, 1, 2, 1, 3, 1, 2, 0];
    let perm = ForkPermutation::from_keys(&dup_keys);
    assert_eq!(perm.distinct_buckets, 4);
    assert_eq!(perm.packed_to_orig, vec![7, 1, 3, 5, 2, 6, 0, 4]);
    let mut sorted_idx = perm.packed_to_orig.clone();
    sorted_idx.sort();
    assert_eq!(sorted_idx, (0..dup_keys.len()).collect::<Vec<_>>());
    let gathered = perm.gather(&dup_keys);
    assert_eq!(gathered, vec![0, 1, 1, 1, 2, 2, 3, 3]);
    let scattered = perm.scatter(&gathered, u32::MAX);
    assert_eq!(scattered, dup_keys);

    // IEEE-754 sortable bucket order including -0.0 < +0.0 and subnormals.
    let ordered = [
        f32::NEG_INFINITY,
        -3.0_f32,
        -f32::MIN_POSITIVE,
        f32::from_bits(0x8000_0001),
        -0.0_f32,
        0.0_f32,
        f32::from_bits(0x0000_0001),
        f32::MIN_POSITIVE,
        3.0_f32,
        f32::INFINITY,
    ];
    let mut keys: Vec<u32> = ordered.iter().map(|&v| sortable_f32_key(v)).collect();
    for pair in keys.windows(2) {
        assert!(pair[0] < pair[1], "key order broken: {} >= {}", pair[0], pair[1]);
    }
    keys.reverse();
    let fp = ForkPermutation::from_keys(&keys);
    let bit_vals: Vec<u32> = ordered.iter().rev().map(|v| v.to_bits()).collect();
    let g_bits = fp.gather(&bit_vals);
    let expected_bits: Vec<u32> = ordered.iter().map(|v| v.to_bits()).collect();
    assert_eq!(g_bits, expected_bits);
    assert_eq!(fp.scatter(&g_bits, 0xdead_beef), bit_vals);
}

#[test]
fn build_physics_forks_interleaved_preserves_multiset() {
    for count in [0usize, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 100, 101] {
        let seq = build_physics_forks(count, false);
        let inter = build_physics_forks(count, true);
        let mut seq_bits: Vec<u32> = seq.iter().map(|w| w.gravity_x.to_bits()).collect();
        let mut inter_bits: Vec<u32> = inter.iter().map(|w| w.gravity_x.to_bits()).collect();
        seq_bits.sort();
        inter_bits.sort();
        assert_eq!(
            inter_bits, seq_bits,
            "build_physics_forks({count}, true) is NOT a permutation of build_physics_forks({count}, false)"
        );
    }
}

#[test]
fn physics_cpu_parity_counts_threads_ticks_and_columns() {
    // Columns round-trip with signed zero, subnormals, Inf, and distinct NaN payloads.
    let mut special = build_base_physics_world();
    special.gravity_x = -0.0;
    special.bodies[0].px = f32::from_bits(0x7fc0_1234);
    special.bodies[0].py = f32::from_bits(0xffc0_abcd);
    special.bodies[0].vx = f32::from_bits(0x7f80_0001);
    special.bodies[0].vy = f32::from_bits(0x0000_0001);
    special.bodies[0].radius = f32::from_bits(0x007f_ffff);
    special.bodies[0].inv_mass = f32::INFINITY;
    special.bodies[0].restitution = f32::NEG_INFINITY;
    let cols = PhysicsColumns::pack(&[special]);
    let bytes = cols.to_le_bytes();
    assert_eq!(bytes.len(), PHYSICS_WORDS_PER_WORLD * 4);
    let restored = PhysicsColumns::from_le_bytes(1, &bytes).expect("valid bytes").unpack();
    assert_world_bits_eq("columns_roundtrip", 0, &special, &restored[0]);
    assert!(PhysicsColumns::from_le_bytes(1, &bytes[..bytes.len() - 1]).is_none());
    assert!(PhysicsColumns::from_le_bytes(usize::MAX, &[]).is_none());

    // Zero, odd, and >4 world counts across ticks=0,1,60 and thread counts 0,1,2,3,4,8,64.
    for count in [0usize, 1, 2, 3, 4, 5, 7, 13] {
        let worlds = build_physics_forks(count, false);
        for ticks in [0u32, 1, 60] {
            let scalar = run_physics_scalar(&worlds, ticks);
            let (packed_un, _) = run_physics_packed_cpu(&worlds, ticks, false);
            let (packed_gr, _) = run_physics_packed_cpu(&worlds, ticks, true);
            assert_eq!(hash_physics_batch(&scalar), hash_physics_batch(&packed_un));
            assert_eq!(hash_physics_batch(&scalar), hash_physics_batch(&packed_gr));
            for i in 0..count {
                assert_world_bits_eq("packed_un", i, &scalar[i], &packed_un[i]);
                assert_world_bits_eq("packed_gr", i, &scalar[i], &packed_gr[i]);
            }
            for threads in [0usize, 1, 2, 3, 4, 8, 64] {
                let par = run_physics_parallel_cpu(&worlds, ticks, threads);
                assert_eq!(par.len(), count);
                for i in 0..count {
                    assert_world_bits_eq(&format!("par_t{threads}"), i, &scalar[i], &par[i]);
                }
            }
        }
    }

    // Edge worlds (including -0.0, coincident bodies, static-only, subnormals, NaN/Inf).
    let edge = make_edge_physics_worlds();
    for ticks in [0u32, 1, 30] {
        let scalar = run_physics_scalar(&edge, ticks);
        let (packed_gr, _) = run_physics_packed_cpu(&edge, ticks, true);
        let par = run_physics_parallel_cpu(&edge, ticks, 3);
        for i in 0..edge.len() {
            assert_world_bits_eq(&format!("edge_packed_t{ticks}"), i, &scalar[i], &packed_gr[i]);
            assert_world_bits_eq(&format!("edge_par_t{ticks}"), i, &scalar[i], &par[i]);
        }
    }

    // Grouping preserves exact order and does not increase active pair vectors.
    let interleaved = build_physics_forks(200, true);
    let ref_out = run_physics_scalar(&interleaved, 120);
    let (gr_out, gr_stats) = run_physics_packed_cpu(&interleaved, 120, true);
    let (ug_out, ug_stats) = run_physics_packed_cpu(&interleaved, 120, false);
    assert_eq!(hash_physics_batch(&ref_out), hash_physics_batch(&gr_out));
    assert_eq!(hash_physics_batch(&ref_out), hash_physics_batch(&ug_out));
    assert_eq!(gr_stats.distinct_buckets, 200);
    assert!(gr_stats.pair_vectors_active <= ug_stats.pair_vectors_active);

    // Pull-out detects 1-ULP tamper and -0.0/+0.0 sign flip.
    assert_eq!(verify_physics_pullout(&interleaved, &gr_out, 120, 50, 42), Ok(50));
    let mut tampered = gr_out.clone();
    tampered[7].bodies[0].px = f32::from_bits(tampered[7].bodies[0].px.to_bits() ^ 1);
    let err = verify_physics_pullout(&interleaved, &tampered, 120, 200, 99)
        .expect_err("tampered copy must fail");
    assert_eq!(err.0, 7);
    assert_eq!(err.1, "px");

    let mut zero_init = vec![build_base_physics_world()];
    zero_init[0].gravity_x = -0.0;
    let zero_ref = run_physics_scalar(&zero_init, 0);
    let mut zero_flip = zero_ref.clone();
    zero_flip[0].gravity_x = 0.0;
    let zerr = verify_physics_pullout(&zero_init, &zero_flip, 0, 1, 1)
        .expect_err("signed zero flip must fail");
    assert_eq!(zerr.3, (-0.0_f32).to_bits());
    assert_eq!(zerr.4, (0.0_f32).to_bits());

    // CPU FMA mutant must diverge from scalar reference.
    let mut a = build_base_physics_world();
    a.gravity_x = 1.75;
    let mut b = a;
    step_physics_world_scalar(&mut a, 240);
    step_physics_world_fma_mutant(&mut b, 240);
    assert!(a.diff_bits(&b).0 > 0, "FMA mutant unexpectedly matched scalar");
}

#[test]
fn domains_edge_cases_tiebreaks_and_tamper_detection() {
    // select_best_fork edge cases
    assert_eq!(select_best_fork::<i64>(&[], |&x| x), None);
    assert_eq!(select_best_fork(&[-99i64], |&x| x), Some(0));
    assert_eq!(select_best_fork(&[5i64, 5, 5], |&x| x), Some(0));
    assert_eq!(select_best_fork(&[1i64, 10, 5, 10, 2], |&x| x), Some(1));
    assert_eq!(select_best_fork(&[-50i64, -10, -10, -100], |&x| x), Some(1));
    assert_eq!(select_best_fork(&[i64::MIN, i64::MIN + 1, i64::MAX, i64::MAX], |&x| x), Some(2));

    // Shop zero-stock control
    let mut zero_shop = ShopWorld::base();
    zero_shop.stock = 0;
    zero_shop.fixed_cost_cents = 5000;
    step_shop_world(&mut zero_shop, 4);
    assert_eq!(zero_shop.units_sold, 0);
    assert_eq!(zero_shop.revenue_cents, 0);
    assert_eq!(zero_shop.profit_cents, -20000);
    assert!(zero_shop.stockout_units > 0);

    // Shop/Match/Retry parallel parity, zero/odd counts, ticks=0, and tamper detection
    for count in [0usize, 1, 5, 29] {
        let shops = build_shop_forks(count);
        let matches = build_match_forks(count);
        let retries = build_retry_forks(count);
        for ticks in [0u32, 1, 40] {
            for threads in [0usize, 1, 3, 8] {
                let s_out = run_domain_parallel(&shops, ticks, threads, step_shop_world);
                let m_out = run_domain_parallel(&matches, ticks, threads, step_match_world);
                let r_out = run_domain_parallel(&retries, ticks, threads, step_retry_world);
                assert_eq!(verify_domain_pullout(&shops, &s_out, ticks, 100, 11, step_shop_world), Ok(count));
                assert_eq!(verify_domain_pullout(&matches, &m_out, ticks, 100, 12, step_match_world), Ok(count));
                assert_eq!(verify_domain_pullout(&retries, &r_out, ticks, 100, 13, step_retry_world), Ok(count));
            }
        }
    }

    // Tamper detection on each domain
    let shops = build_shop_forks(10);
    let mut s_out = run_domain_parallel(&shops, 20, 2, step_shop_world);
    s_out[4].profit_cents += 1;
    assert_eq!(verify_domain_pullout(&shops, &s_out, 20, 10, 9, step_shop_world), Err(4));

    let matches = build_match_forks(10);
    let mut m_out = run_domain_parallel(&matches, 20, 2, step_match_world);
    m_out[6].contacts = m_out[6].contacts.wrapping_add(1);
    assert_eq!(verify_domain_pullout(&matches, &m_out, 20, 10, 9, step_match_world), Err(6));

    let retries = build_retry_forks(10);
    let mut r_out = run_domain_parallel(&retries, 20, 2, step_retry_world);
    r_out[2].total_latency_ms += 1;
    assert_eq!(verify_domain_pullout(&retries, &r_out, 20, 10, 9, step_retry_world), Err(2));

    // Retry boundary parameters: jitter 0 & clamped >50, max_retries 0 & 20
    let mut r0 = RetryWorld::base();
    r0.max_retries = 0;
    r0.jitter_pct = 0;
    step_retry_world(&mut r0, 25);
    assert_eq!(r0.total_attempts, 25);
    assert_eq!(r0.succeeded + r0.exhausted, 25);

    let mut rhi = RetryWorld::base();
    rhi.max_retries = 20;
    rhi.jitter_pct = 200; // must clamp to 50 without underflow
    step_retry_world(&mut rhi, 25);
    assert_eq!(rhi.succeeded + rhi.exhausted, 25);

    // MatchWorld deterministic tie-free check on empty/single
    let m0: Vec<MatchWorld> = Vec::new();
    assert_eq!(verify_domain_pullout(&m0, &m0, 10, 10, 1, step_match_world), Ok(0));
}

#[test]
fn metal_gpu_parity_edge_cases_and_no_fallback() {
    let Some(rt) = metal_runtime_path() else {
        panic!("SLIME_GPU_METAL must be set to verify real Metal GPU execution");
    };

    // No silent CPU fallback on missing runtime, invalid MSL, or wrong entry name.
    assert!(run_physics_metal_gpu(
        &PathBuf::from("/nonexistent/slime_gpu_metal"),
        &build_physics_forks(1, false),
        1,
        "slime_forks_physics",
        PHYSICS_MSL_SOURCE,
    )
    .is_err());
    assert!(run_physics_metal_gpu(
        &rt,
        &build_physics_forks(1, false),
        1,
        "slime_forks_physics",
        "kernel void broken( { INVALID MSL",
    )
    .is_err());
    assert!(run_physics_metal_gpu(
        &rt,
        &build_physics_forks(1, false),
        1,
        "does_not_exist",
        PHYSICS_MSL_SOURCE,
    )
    .is_err());

    // count = 0
    let z = run_physics_metal_gpu(&rt, &[], 240, "slime_forks_physics", PHYSICS_MSL_SOURCE)
        .expect("empty gpu run");
    assert_eq!(z.count, 0);
    assert!(z.worlds.is_empty());

    // Non-multiples of workgroup size (256): 1, 2, 3, 5, 255, 256, 257, 513.
    for count in [1usize, 2, 3, 5, 255, 256, 257, 513] {
        let init = build_physics_forks(count, false);
        let expected = run_physics_scalar(&init, 60);
        let got = run_physics_metal_gpu(&rt, &init, 60, "slime_forks_physics", PHYSICS_MSL_SOURCE)
            .expect("metal gpu run");
        assert_eq!(got.worlds.len(), count);
        for i in 0..count {
            assert_world_bits_eq(&format!("gpu_count{count}"), i, &expected[i], &got.worlds[i]);
        }
    }

    // ticks = 0 preserves exact bits (including -0.0, subnormals, NaN payloads, Inf).
    let mut edge = make_edge_physics_worlds();
    edge[0].bodies[0].px = f32::from_bits(0x7fc0_1234);
    edge[0].bodies[0].py = f32::from_bits(0xffc0_5678);
    let gpu_t0 = run_physics_metal_gpu(&rt, &edge, 0, "slime_forks_physics", PHYSICS_MSL_SOURCE)
        .expect("gpu ticks=0");
    for i in 0..edge.len() {
        assert_world_bits_eq("gpu_t0", i, &edge[i], &gpu_t0.worlds[i]);
    }

    // Edge worlds on GPU for ticks=1 and ticks=30 (compare non-NaN bit-for-bit, NaN vs NaN).
    for ticks in [1u32, 30] {
        let edge_run = make_edge_physics_worlds();
        let expected = run_physics_scalar(&edge_run, ticks);
        let got = run_physics_metal_gpu(&rt, &edge_run, ticks, "slime_forks_physics", PHYSICS_MSL_SOURCE)
            .expect("gpu edge run");
        for i in 0..edge_run.len() {
            let e = expected[i];
            let g = got.worlds[i];
            let check = |name: &str, body: usize, a: f32, b: f32| {
                if a.is_nan() && b.is_nan() {
                    return;
                }
                assert_eq!(
                    a.to_bits(),
                    b.to_bits(),
                    "gpu_edge_t{ticks} world {i} body {body} field {name}: cpu={a:?} ({:#010x}) gpu={b:?} ({:#010x})",
                    a.to_bits(),
                    b.to_bits()
                );
            };
            check("gravity_x", 0, e.gravity_x, g.gravity_x);
            for b_idx in 0..BODIES_PER_WORLD {
                let ea = e.bodies[b_idx];
                let gb = g.bodies[b_idx];
                check("px", b_idx, ea.px, gb.px);
                check("py", b_idx, ea.py, gb.py);
                check("vx", b_idx, ea.vx, gb.vx);
                check("vy", b_idx, ea.vy, gb.vy);
                check("radius", b_idx, ea.radius, gb.radius);
                check("inv_mass", b_idx, ea.inv_mass, gb.inv_mass);
                check("restitution", b_idx, ea.restitution, gb.restitution);
            }
        }
    }

    // GPU FMA mutant must diverge bit-for-bit.
    let sample = build_physics_forks(16, false);
    let cpu_ref = run_physics_scalar(&sample, 240);
    let mutant = run_physics_metal_gpu(
        &rt,
        &sample,
        240,
        "slime_forks_physics_mutant",
        PHYSICS_MSL_FMA_MUTANT,
    )
    .expect("gpu mutant run");
    let diffs: usize = cpu_ref
        .iter()
        .zip(&mutant.worlds)
        .map(|(a, b)| a.diff_bits(b).0)
        .sum();
    assert!(diffs > 0, "GPU FMA mutant unexpectedly matched scalar");
}

#[test]
fn metal_gpu_soft_float_ieee754_corners() {
    let Some(rt) = metal_runtime_path() else {
        panic!("SLIME_GPU_METAL must be set to verify MSL soft-float IEEE-754 rounding");
    };

    let vals: &[u32] = &[
        0x0000_0000, // +0.0
        0x8000_0000, // -0.0
        0x0000_0001, // min pos subnormal
        0x0000_0002,
        0x0000_0003,
        0x003f_ffff,
        0x0040_0000,
        0x007f_fffe,
        0x007f_ffff, // max pos subnormal
        0x0080_0000, // min pos normal (2^-126)
        0x0080_0001,
        0x0080_0002,
        0x0080_0003,
        0x8000_0001, // min neg subnormal
        0x807f_ffff, // max mag neg subnormal
        0x8080_0000, // -min normal
        0x3380_0000, // 2^-24
        0x3300_0000, // 2^-25
        0x3340_0000, // 1.5 * 2^-25
        0x3c88_8889, // 1/60
        0x3f00_0000, // 0.5
        0x3f7e_b852, // 0.995
        0x3f7f_ffff, // 1 - ulp
        0x3f80_0000, // 1.0
        0x3f80_0001, // 1 + ulp
        0x3fc0_0000, // 1.5
        0x4000_0000, // 2.0
        0x4040_0000, // 3.0
        0xbf80_0000, // -1.0
        0xbf7f_ffff, // -(1 - ulp)
        0xbf80_0001, // -(1 + ulp)
        0xc11c_cccd, // -9.8
        0x7300_0000, // near overflow addend for f32::MAX
        0x7380_0000, // 0.5 ulp of f32::MAX * 2
        0x7f00_0000, // 2^127
        0x7f7f_fffe,
        0x7f7f_ffff, // f32::MAX
        0xff7f_ffff, // -f32::MAX
        0x7f80_0000, // +Inf
        0xff80_0000, // -Inf
        0x7fc0_0000, // +qNaN
        0x7fc0_1234, // +qNaN payload
        0xffc0_0001, // -qNaN payload
    ];

    let n = vals.len();
    let total_pairs = n * n;
    let probe_src = format!(
        "{PHYSICS_MSL_SOURCE}\n{}",
        r#"
kernel void probe_soft_float(
    device const uint *vals [[buffer(0)]],
    device uint *out_words [[buffer(1)]],
    constant uint4 *params [[buffer(2)]],
    uint gid [[thread_position_in_grid]]
) {
    uint n = params[0].x;
    uint total = n * n;
    if (gid >= total) return;
    uint ia = gid / n;
    uint ib = gid % n;
    uint a = vals[ia];
    uint b = vals[ib];
    uint base = gid * 5u;
    out_words[base + 0u] = fadd_rn(a, b);
    out_words[base + 1u] = fsub_rn(a, b);
    out_words[base + 2u] = fmul_rn(a, b);
    out_words[base + 3u] = fdiv_rn(a, b);
    out_words[base + 4u] = fsqrt_rn(a);
}
"#
    );

    let mut driver = NativeGpuDriver::spawn(&rt).expect("spawn metal driver");
    let usage = BufferUsage::STORAGE
        .union(BufferUsage::COPY_DST)
        .union(BufferUsage::COPY_SRC);
    let in_bytes: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
    let out_byte_len = (total_pairs * 5 * 4) as u64;
    let mut params = [0u8; 16];
    params[0..4].copy_from_slice(&(n as u32).to_le_bytes());

    driver
        .alloc_buffer(
            1,
            &BufferDesc {
                label: "sf_in".into(),
                byte_size: in_bytes.len() as u64,
                usage,
                memory: MemoryKind::DeviceLocal,
            },
        )
        .expect("alloc in");
    driver
        .alloc_buffer(
            2,
            &BufferDesc {
                label: "sf_out".into(),
                byte_size: out_byte_len,
                usage,
                memory: MemoryKind::DeviceLocal,
            },
        )
        .expect("alloc out");
    driver
        .alloc_buffer(
            3,
            &BufferDesc {
                label: "sf_params".into(),
                byte_size: 16,
                usage: BufferUsage::UNIFORM.union(BufferUsage::COPY_DST),
                memory: MemoryKind::DeviceLocal,
            },
        )
        .expect("alloc params");
    driver
        .compile_pipeline(1, "probe_soft_float", [256, 1, 1], probe_src.as_bytes())
        .expect("compile probe");
    driver.write_buffer(1, 0, &in_bytes).expect("write in");
    driver.write_buffer(3, 0, &params).expect("write params");
    let groups = (total_pairs as u32).div_ceil(256);
    driver
        .submit_dispatch(
            QueueId(0),
            1,
            DispatchMode::Direct([groups, 1, 1]),
            &[(1, 0), (2, 0), (3, 0)],
            &[],
            true,
            false,
        )
        .expect("dispatch probe");
    let out_bytes = driver.read_buffer(2, 0, out_byte_len).expect("read out");
    let _ = driver.release_buffer(1);
    let _ = driver.release_buffer(2);
    let _ = driver.release_buffer(3);

    let mut errors = Vec::new();
    for ia in 0..n {
        for ib in 0..n {
            let gid = ia * n + ib;
            let a_bits = vals[ia];
            let b_bits = vals[ib];
            let a = f32::from_bits(a_bits);
            let b = f32::from_bits(b_bits);
            let checks = [
                ("fadd", (a + b).to_bits()),
                ("fsub", (a - b).to_bits()),
                ("fmul", (a * b).to_bits()),
                ("fdiv", (a / b).to_bits()),
                ("fsqrt", a.sqrt().to_bits()),
            ];
            for (k, (op, exp_bits)) in checks.into_iter().enumerate() {
                let off = (gid * 5 + k) * 4;
                let got_bits = u32::from_le_bytes([
                    out_bytes[off],
                    out_bytes[off + 1],
                    out_bytes[off + 2],
                    out_bytes[off + 3],
                ]);
                let exp_nan = f32::from_bits(exp_bits).is_nan();
                let got_nan = f32::from_bits(got_bits).is_nan();
                if exp_nan && got_nan {
                    continue;
                }
                if got_bits != exp_bits {
                    errors.push(format!(
                        "{op}({a_bits:#010x}, {b_bits:#010x}): expected {exp_bits:#010x} ({:?}), got {got_bits:#010x} ({:?})",
                        f32::from_bits(exp_bits),
                        f32::from_bits(got_bits)
                    ));
                }
            }
        }
    }

    assert!(
        errors.is_empty(),
        "soft-float MSL IEEE-754 mismatches ({} total):\n{}",
        errors.len(),
        errors.join("\n")
    );
}
