//! Exhaustive G03 verification of bounded `slime_tasks::par_for_reduce` scheduling,
//! analytical leaf splitting parity, and panic safety.

use std::collections::HashSet;
use std::ops::Range;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;
use std::thread::{self, ThreadId};

fn ref_build_ranges(range: Range<usize>, leaf: usize, out: &mut Vec<Range<usize>>) {
    let n = range.end - range.start;
    if n <= leaf {
        out.push(range);
        return;
    }
    let mid = range.start + n / 2;
    ref_build_ranges(range.start..mid, leaf, out);
    ref_build_ranges(mid..range.end, leaf, out);
}

fn ref_reduce_tree<T>(slots: &mut [Option<T>], lo: usize, hi: usize, reduce: &impl Fn(T, T) -> T) -> T {
    if hi - lo == 1 {
        return slots[lo].take().expect("slot");
    }
    let mid = lo + (hi - lo) / 2;
    let l = ref_reduce_tree(slots, lo, mid, reduce);
    let r = ref_reduce_tree(slots, mid, hi, reduce);
    reduce(l, r)
}

#[test]
fn effective_worker_count_is_strictly_bounded() {
    assert_eq!(slime_tasks::par_for::effective_worker_count(1, 0), 1);
    assert_eq!(slime_tasks::par_for::effective_worker_count(10_000, 1000), slime_tasks::par_for::MAX_PAR_WORKERS);
    assert_eq!(slime_tasks::par_for::effective_worker_count(usize::MAX, 1000), slime_tasks::par_for::MAX_PAR_WORKERS);
    assert_eq!(slime_tasks::par_for::effective_worker_count(10_000, 7), 7);
    assert!(slime_tasks::par_for::effective_worker_count(0, 1000) >= 1);
    assert!(slime_tasks::par_for::effective_worker_count(0, 1000) <= slime_tasks::par_for::MAX_PAR_WORKERS);
}

#[test]
fn analytical_leaf_split_matches_reference_tree_bit_for_bit() {
    // Use a non-associative combiner (FNV-like hash fold) so ANY split/order
    // mismatch immediately produces a different integer.
    let combine = |a: u64, b: u64| a.wrapping_mul(0x100000001b3).wrapping_add(b.rotate_left(7));
    let leaf_fn = |r: Range<usize>| {
        r.fold(0x811c9dc5u64, |h, i| h.wrapping_mul(16777619) ^ (i as u64 + 1))
    };
    for len in [0usize, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 257] {
        for leaf in [1usize, 2, 3, 4, 5, 7, 8, 16, 64, 257] {
            let expected = if len == 0 {
                0xdead_beef
            } else {
                let mut ranges = Vec::new();
                ref_build_ranges(0..len, leaf, &mut ranges);
                let mut slots: Vec<Option<u64>> = ranges.into_iter().map(|r| Some(leaf_fn(r))).collect();
                let n = slots.len();
                ref_reduce_tree(&mut slots, 0, n, &combine)
            };
            for threads in [1usize, 2, 4, 8] {
                let got = slime_tasks::par_for_reduce(threads, len, leaf, 0xdead_beef, leaf_fn, combine);
                assert_eq!(got, expected, "len={len} leaf={leaf} threads={threads}");
            }
        }
    }
}

#[test]
fn high_requested_threads_caps_spawned_workers_and_propagates_panics() {
    let seen = Mutex::new(HashSet::<ThreadId>::new());
    let total = slime_tasks::par_for_reduce(
        256,
        256,
        1,
        0u64,
        |r| {
            seen.lock().expect("lock").insert(thread::current().id());
            r.start as u64
        },
        |a, b| a + b,
    );
    assert_eq!(total, 256 * 255 / 2);
    assert!(seen.lock().expect("lock").len() <= slime_tasks::par_for::MAX_PAR_WORKERS);

    let panicked = catch_unwind(AssertUnwindSafe(|| {
        slime_tasks::par_for_reduce(
            4,
            64,
            4,
            0u64,
            |r| {
                if r.start == 20 {
                    panic!("deliberate leaf panic");
                }
                r.start as u64
            },
            |a, b| a + b,
        )
    }));
    assert!(panicked.is_err(), "expected worker panic to propagate cleanly");
}
