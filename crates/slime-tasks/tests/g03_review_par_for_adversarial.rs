//! Independent blind adversarial tests for G03 bounded `par_for` / `par_for_reduce`.

use slime_tasks::par_for::{effective_worker_count, MAX_PAR_WORKERS};
use slime_tasks::{par_for, par_for_reduce};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

fn reference_leaves(lo: usize, hi: usize, leaf: usize, out: &mut Vec<(usize, usize)>) {
    let n = hi - lo;
    if n <= leaf {
        out.push((lo, hi));
        return;
    }
    let mid = lo + n / 2;
    reference_leaves(lo, mid, leaf, out);
    reference_leaves(mid, hi, leaf, out);
}

#[test]
fn effective_worker_count_bounds_all_extremes() {
    assert_eq!(effective_worker_count(0, 0), 1);
    assert_eq!(effective_worker_count(0, 1), 1);
    assert!(effective_worker_count(0, 1000) <= MAX_PAR_WORKERS);
    assert_eq!(effective_worker_count(1, 1000), 1);
    assert_eq!(effective_worker_count(MAX_PAR_WORKERS, 1000), MAX_PAR_WORKERS);
    assert_eq!(effective_worker_count(MAX_PAR_WORKERS + 1, 1000), MAX_PAR_WORKERS);
    assert_eq!(effective_worker_count(usize::MAX, 1000), MAX_PAR_WORKERS);
    assert_eq!(effective_worker_count(usize::MAX, 3), 3);
}

#[test]
fn non_associative_reduction_and_identity_are_bit_exact_across_worker_counts() {
    // Empty input must preserve signed zero identity bit-for-bit.
    let empty = par_for_reduce(8, 0, 4, -0.0f64, |_| 1.0f64, |a, b| a + b);
    assert_eq!(empty.to_bits(), (-0.0f64).to_bits());

    // Cancellation-heavy f64 series exposing any regrouping difference.
    let data: Vec<f64> = (0..10003)
        .map(|i| match i % 5 {
            0 => 1e16,
            1 => 1.0,
            2 => -1e16,
            3 => 1e-8 * (i as f64 + 1.0),
            _ => -0.0,
        })
        .collect();
    for leaf in [1usize, 2, 3, 7, 16, 17, 64, 513, 10002, 10003, 10004, usize::MAX] {
        let mut expected_ranges = Vec::new();
        reference_leaves(0, data.len(), leaf, &mut expected_ranges);
        fn ref_reduce(data: &[f64], ranges: &[(usize, usize)]) -> f64 {
            if ranges.len() == 1 {
                let (lo, hi) = ranges[0];
                return data[lo..hi].iter().copied().fold(0.0f64, |a, b| a + b);
            }
            let mid = ranges.len() / 2;
            ref_reduce(data, &ranges[..mid]) + ref_reduce(data, &ranges[mid..])
        }
        let oracle = ref_reduce(&data, &expected_ranges).to_bits();
        for threads in [0usize, 1, 2, 3, 4, 8, 16, 64, 128] {
            let got = par_for_reduce(
                threads,
                data.len(),
                leaf,
                0.0f64,
                |r| data[r].iter().copied().fold(0.0f64, |a, b| a + b),
                |a, b| a + b,
            )
            .to_bits();
            assert_eq!(got, oracle, "leaf={leaf} threads={threads}");
        }
    }
}

#[test]
fn par_for_visits_every_index_exactly_once_and_propagates_panics() {
    for len in [1usize, 2, 3, 5, 17, 63, 64, 65, 255, 256, 257, 1000] {
        for leaf in [1usize, 3, 7, 16, 64] {
            let hits: Vec<AtomicUsize> = (0..len).map(|_| AtomicUsize::new(0)).collect();
            let observed = Mutex::new(Vec::new());
            par_for_reduce(
                8,
                len,
                leaf,
                (),
                |r| {
                    observed.lock().expect("lock observed").push((r.start, r.end));
                    for i in r {
                        hits[i].fetch_add(1, Ordering::Relaxed);
                    }
                },
                |(), ()| (),
            );
            for (i, c) in hits.iter().enumerate() {
                assert_eq!(c.load(Ordering::Relaxed), 1, "len={len} leaf={leaf} idx={i}");
            }
            let mut got = observed.into_inner().expect("observed mutex unpoisoned");
            got.sort_unstable();
            let mut expected = Vec::new();
            reference_leaves(0, len, leaf, &mut expected);
            assert_eq!(got, expected, "partition mismatch len={len} leaf={leaf}");
        }
    }

    // Panic in worker leaf must propagate cleanly without hanging.
    let res = catch_unwind(AssertUnwindSafe(|| {
        par_for(8, 257, 16, |i| {
            if i == 173 {
                panic!("boom-173");
            }
        });
    }));
    let err = res.expect_err("expected panic propagation");
    let msg = err
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| err.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("");
    assert!(msg.contains("boom-173"), "unexpected panic payload: {msg}");
}
