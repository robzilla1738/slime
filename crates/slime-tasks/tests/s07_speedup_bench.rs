//! S07 4-core speedup measurement for even-work `par_for_disjoint` and `par_map`.
//!
//! Prints observed timings so CI/review logs record exact builds and ratios.
//! Asserts exact serial equality across 1 and 4 threads and >= 3.6x speedup on
//! 4 cores when run in `--release` mode on a >= 4-core machine.

use std::hint::black_box;
use std::time::Instant;

use slime_tasks::{par_for_disjoint, par_map};

fn mix_kernel(seed: u64, rounds: u32) -> u64 {
    let mut x = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    for _ in 0..rounds {
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
    }
    x
}

fn median_ms(samples: &mut [f64]) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

#[test]
fn even_work_disjoint_and_map_scale_on_4_cores() {
    let n = if cfg!(debug_assertions) { 16_384 } else { 262_144 };
    let rounds = if cfg!(debug_assertions) { 32 } else { 128 };
    let base: Vec<u64> = (0..n as u64).collect();
    let mut serial = base.clone();
    for v in &mut serial {
        *v = mix_kernel(*v, rounds);
    }

    let mut t1_samples = Vec::new();
    let mut t4_samples = Vec::new();
    let mut map_t1 = Vec::new();
    let mut map_t4 = Vec::new();

    // 1 warmup iteration + 7 measured samples (printing raw samples for transparency).
    for iter in 0..8 {
        let mut buf1 = base.clone();
        let s = Instant::now();
        par_for_disjoint(1, &mut buf1, 0, |_, chunk| {
            for v in chunk.iter_mut() {
                *v = mix_kernel(*v, rounds);
            }
        });
        let dt1 = s.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(buf1, serial);
        black_box(&buf1);

        let mut buf4 = base.clone();
        let s = Instant::now();
        par_for_disjoint(4, &mut buf4, 0, |_, chunk| {
            for v in chunk.iter_mut() {
                *v = mix_kernel(*v, rounds);
            }
        });
        let dt4 = s.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(buf4, serial);
        black_box(&buf4);

        let s = Instant::now();
        let m1 = par_map(1, &base, 0, |_, &v| mix_kernel(v, rounds));
        let dm1 = s.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(m1, serial);

        let s = Instant::now();
        let m4 = par_map(4, &base, 0, |_, &v| mix_kernel(v, rounds));
        let dm4 = s.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(m4, serial);

        if iter > 0 {
            t1_samples.push(dt1);
            t4_samples.push(dt4);
            map_t1.push(dm1);
            map_t4.push(dm4);
        }
    }

    let d1 = median_ms(&mut t1_samples);
    let d4 = median_ms(&mut t4_samples);
    let m1 = median_ms(&mut map_t1);
    let m4 = median_ms(&mut map_t4);
    let disjoint_speedup = d1 / d4;
    let map_speedup = m1 / m4;
    eprintln!(
        "[s07-bench] par_for_disjoint 1c={d1:.3}ms 4c={d4:.3}ms speedup={disjoint_speedup:.2}x (4c samples={t4_samples:.2?}) | par_map 1c={m1:.3}ms 4c={m4:.3}ms speedup={map_speedup:.2}x (4c samples={map_t4:.2?})"
    );
    let avail = std::thread::available_parallelism().map_or(1, usize::from);
    if !cfg!(debug_assertions) && avail >= 4 {
        assert!(
            disjoint_speedup >= 3.6,
            "par_for_disjoint 4-core speedup {disjoint_speedup:.2}x < 3.60x (1c={d1:.3}ms 4c={d4:.3}ms)"
        );
        assert!(
            map_speedup >= 3.6,
            "par_map 4-core speedup {map_speedup:.2}x < 3.60x (1c={m1:.3}ms 4c={m4:.3}ms)"
        );
    }
}
