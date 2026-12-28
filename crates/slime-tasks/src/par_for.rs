//! Deterministic fixed-arity binary chunk-tree `par_for` and `par_for_reduce`.
//!
//! Because the chunk split tree depends solely on `(len, leaf_size)` and NEVER on
//! `threads`, non-associative IEEE-754 `f32`/`f64` reductions produce the exact same
//! bit pattern across `1`, `2`, `4`, `8`, and `16` worker threads.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

const PAR_TARGET_CHUNKS: usize = 256;

/// Partition `0..len` into deterministic leaves of at most `leaf_size` elements,
/// run `map_leaf` across `threads` scoped workers, and reduce in fixed binary-tree order.
///
/// Passing `threads == 0` uses detected hardware parallelism (respecting OS affinity
/// and cgroup quotas). Passing `leaf_size == 0` derives the chunk size from `len` alone
/// so the binary reduction tree stays independent of `threads`.
pub fn par_for_reduce<T, M, R>(
    threads: usize,
    len: usize,
    leaf_size: usize,
    identity: T,
    map_leaf: M,
    reduce: R,
) -> T
where
    T: Send,
    M: Fn(Range<usize>) -> T + Sync,
    R: Fn(T, T) -> T + Sync,
{
    if len == 0 {
        return identity;
    }
    let leaf = if leaf_size > 0 {
        leaf_size
    } else {
        len.div_ceil(PAR_TARGET_CHUNKS).max(1)
    };
    let mut ranges = Vec::new();
    build_tree_ranges(0..len, leaf, &mut ranges);

    let requested = if threads == 0 {
        std::thread::available_parallelism().map_or(1, usize::from)
    } else {
        threads
    };
    let workers = requested.min(ranges.len());
    if workers == 1 {
        let mut results: Vec<Option<T>> = ranges.into_iter().map(|r| Some(map_leaf(r))).collect();
        let n = results.len();
        return reduce_binary(&mut results, 0, n, &reduce);
    }

    let next_idx = AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel::<(usize, T)>();
    std::thread::scope(|s| {
        for _ in 0..workers {
            let next_idx = &next_idx;
            let ranges = &ranges;
            let map_leaf = &map_leaf;
            let tx = tx.clone();
            s.spawn(move || loop {
                let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                if idx >= ranges.len() {
                    break;
                }
                let val = map_leaf(ranges[idx].clone());
                let _ = tx.send((idx, val));
            });
        }
        drop(tx);
        let mut results: Vec<Option<T>> = (0..ranges.len()).map(|_| None).collect();
        for (idx, val) in rx {
            results[idx] = Some(val);
        }
        let n = results.len();
        reduce_binary(&mut results, 0, n, &reduce)
    })
}

/// Execute `body(idx)` over `0..len` using the same deterministic chunk-tree partitioning.
pub fn par_for<F>(threads: usize, len: usize, leaf_size: usize, body: F)
where
    F: Fn(usize) + Sync,
{
    par_for_reduce(
        threads,
        len,
        leaf_size,
        (),
        |range| {
            for i in range {
                body(i);
            }
        },
        |(), ()| (),
    );
}

fn build_tree_ranges(range: Range<usize>, leaf: usize, out: &mut Vec<Range<usize>>) {
    let n = range.end - range.start;
    if n <= leaf {
        out.push(range);
        return;
    }
    let mid = range.start + n / 2;
    build_tree_ranges(range.start..mid, leaf, out);
    build_tree_ranges(mid..range.end, leaf, out);
}

fn reduce_binary<T>(slots: &mut [Option<T>], lo: usize, hi: usize, reduce: &(impl Fn(T, T) -> T + Sync)) -> T {
    if hi - lo == 1 {
        return slots[lo].take().expect("leaf slot populated");
    }
    let mid = lo + (hi - lo) / 2;
    let left = reduce_binary(slots, lo, mid, reduce);
    let right = reduce_binary(slots, mid, hi, reduce);
    reduce(left, right)
}
