//! Deterministic fixed-arity binary chunk-tree `par_for` and `par_for_reduce`.
//!
//! Because the chunk split tree depends solely on `(len, leaf_size)` and NEVER on
//! `threads`, non-associative IEEE-754 `f32`/`f64` reductions produce the exact same
//! bit pattern across `1`, `2`, `4`, `8`, and `16` worker threads.
//!
//! Parallel scheduling is strictly bounded by [`MAX_PAR_WORKERS`], computes leaf
//! bounds analytically in `O(log(len / leaf))` time with zero range-table heap
//! allocations, and collects per-worker results without per-leaf channel nodes.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

const PAR_TARGET_CHUNKS: usize = 256;

/// Hard upper bound on OS worker threads spawned by a single `par_for` / `par_for_reduce`.
pub const MAX_PAR_WORKERS: usize = 64;

/// Returns the bounded worker count for `requested` threads across `n_leaves` chunks.
/// Passing `0` detects hardware parallelism (respecting OS affinity and cgroup quotas).
pub fn effective_worker_count(requested: usize, n_leaves: usize) -> usize {
    let raw = if requested == 0 {
        std::thread::available_parallelism().map_or(1, usize::from)
    } else {
        requested
    };
    raw.clamp(1, MAX_PAR_WORKERS).min(n_leaves.max(1))
}

/// Partition `0..len` into deterministic leaves of at most `leaf_size` elements,
/// run `map_leaf` across bounded scoped workers, and reduce in fixed binary-tree order.
///
/// Passing `threads == 0` uses detected hardware parallelism (bounded by [`MAX_PAR_WORKERS`]).
/// Passing `leaf_size == 0` derives the chunk size from `len` alone so the binary
/// reduction tree stays independent of `threads`.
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
    let n_leaves = leaf_count(len, leaf);
    let workers = effective_worker_count(threads, n_leaves);
    if workers == 1 {
        return reduce_inline(0, len, leaf, &map_leaf, &reduce);
    }

    let next_idx = AtomicUsize::new(0);
    let per_worker_cap = n_leaves.div_ceil(workers);
    let mut results: Vec<Option<T>> = (0..n_leaves).map(|_| None).collect();
    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers - 1);
        for _ in 0..(workers - 1) {
            let next_idx = &next_idx;
            let map_leaf = &map_leaf;
            handles.push(s.spawn(move || {
                let mut local = Vec::with_capacity(per_worker_cap);
                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= n_leaves {
                        break;
                    }
                    let range = leaf_range(len, leaf, idx);
                    local.push((idx, map_leaf(range)));
                }
                local
            }));
        }
        // Main thread participates as one of the `workers` bounded executors.
        let mut main_local = Vec::with_capacity(per_worker_cap);
        loop {
            let idx = next_idx.fetch_add(1, Ordering::Relaxed);
            if idx >= n_leaves {
                break;
            }
            let range = leaf_range(len, leaf, idx);
            main_local.push((idx, map_leaf(range)));
        }
        for (idx, val) in main_local {
            results[idx] = Some(val);
        }
        for handle in handles {
            let local = match handle.join() {
                Ok(items) => items,
                Err(payload) => std::panic::resume_unwind(payload),
            };
            for (idx, val) in local {
                results[idx] = Some(val);
            }
        }
    });
    reduce_binary(&mut results, 0, n_leaves, &reduce)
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

/// Mutate `data` in place across strictly disjoint chunks (`split_at_mut`, zero `unsafe`).
///
/// Each worker invocation receives `(start_index, &mut data[start_index..end_index])`.
/// Matches a serial loop exactly when `body` depends only on each element's own slot.
pub fn par_for_disjoint<T, F>(threads: usize, data: &mut [T], leaf_size: usize, body: F)
where
    T: Send,
    F: Fn(usize, &mut [T]) + Sync,
{
    let len = data.len();
    if len == 0 {
        return;
    }
    let leaf = if leaf_size > 0 {
        leaf_size
    } else {
        len.div_ceil(PAR_TARGET_CHUNKS).max(1)
    };
    let n_leaves = leaf_count(len, leaf);
    let workers = effective_worker_count(threads, n_leaves);
    if workers == 1 {
        body(0, data);
        return;
    }
    // Split recursively along the exact same `mid = lo + n / 2` tree so chunks are disjoint.
    let mut chunks: Vec<(usize, &mut [T])> = Vec::with_capacity(n_leaves);
    split_disjoint(0, data, leaf, &mut chunks);
    chunks.reverse();
    let queue = std::sync::Mutex::new(chunks);
    let pop_next = || queue.lock().unwrap_or_else(|e| e.into_inner()).pop();
    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers - 1);
        for _ in 0..(workers - 1) {
            let pop_next = &pop_next;
            let body = &body;
            handles.push(s.spawn(move || {
                while let Some((start, slice)) = pop_next() {
                    body(start, slice);
                }
            }));
        }
        while let Some((start, slice)) = pop_next() {
            body(start, slice);
        }
        for handle in handles {
            if let Err(payload) = handle.join() {
                std::panic::resume_unwind(payload);
            }
        }
    });
}

fn split_disjoint<'a, T>(lo: usize, slice: &'a mut [T], leaf: usize, out: &mut Vec<(usize, &'a mut [T])>) {
    let n = slice.len();
    if n <= leaf {
        out.push((lo, slice));
        return;
    }
    let mid = n / 2;
    let (left, right) = slice.split_at_mut(mid);
    split_disjoint(lo, left, leaf, out);
    split_disjoint(lo + mid, right, leaf, out);
}

/// Map `items` in parallel across bounded workers, preserving exact serial output order.
pub fn par_map<T, R, F>(threads: usize, items: &[T], leaf_size: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
{
    let len = items.len();
    if len == 0 {
        return Vec::new();
    }
    let leaf = if leaf_size > 0 {
        leaf_size
    } else {
        len.div_ceil(PAR_TARGET_CHUNKS).max(1)
    };
    let n_leaves = leaf_count(len, leaf);
    let workers = if leaf_size > 0 {
        effective_worker_count(threads, n_leaves)
    } else {
        effective_worker_count(threads, len)
    };
    if workers == 1 {
        return items.iter().enumerate().map(|(i, x)| f(i, x)).collect();
    }
    if leaf_size == 0 {
        let q = len / workers;
        let r = len % workers;
        let split = |w: usize| (w * q + w.min(r))..((w + 1) * q + (w + 1).min(r));
        let mut out = Vec::with_capacity(len);
        let mut rest: Vec<Vec<R>> = Vec::with_capacity(workers - 1);
        std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(workers - 1);
            for w in 1..workers {
                let range = split(w);
                let lo = range.start;
                let slice = &items[range];
                let f = &f;
                handles.push(s.spawn(move || {
                    let mut buf = Vec::with_capacity(slice.len());
                    buf.extend(slice.iter().enumerate().map(|(off, x)| f(lo + off, x)));
                    buf
                }));
            }
            let r0 = split(0);
            out.extend(items[r0].iter().enumerate().map(|(off, x)| f(off, x)));
            for handle in handles {
                match handle.join() {
                    Ok(buf) => rest.push(buf),
                    Err(payload) => std::panic::resume_unwind(payload),
                }
            }
        });
        for mut buf in rest {
            out.append(&mut buf);
        }
        return out;
    }
    let next_idx = AtomicUsize::new(0);
    let mut leaves: Vec<Option<Vec<R>>> = (0..n_leaves).map(|_| None).collect();
    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers - 1);
        for _ in 0..(workers - 1) {
            let next_idx = &next_idx;
            let f = &f;
            handles.push(s.spawn(move || {
                let mut local = Vec::new();
                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= n_leaves {
                        break;
                    }
                    let range = leaf_range(len, leaf, idx);
                    let mut buf = Vec::with_capacity(range.len());
                    for i in range {
                        buf.push(f(i, &items[i]));
                    }
                    local.push((idx, buf));
                }
                local
            }));
        }
        let mut main_local = Vec::new();
        loop {
            let idx = next_idx.fetch_add(1, Ordering::Relaxed);
            if idx >= n_leaves {
                break;
            }
            let range = leaf_range(len, leaf, idx);
            let mut buf = Vec::with_capacity(range.len());
            for i in range {
                buf.push(f(i, &items[i]));
            }
            main_local.push((idx, buf));
        }
        for (idx, buf) in main_local {
            leaves[idx] = Some(buf);
        }
        for handle in handles {
            let local = match handle.join() {
                Ok(v) => v,
                Err(payload) => std::panic::resume_unwind(payload),
            };
            for (idx, buf) in local {
                leaves[idx] = Some(buf);
            }
        }
    });
    let mut out = if let Some(mut first) = leaves[0].take() {
        first.reserve(len - first.len());
        first
    } else {
        Vec::with_capacity(len)
    };
    for mut chunk in leaves.into_iter().skip(1).flatten() {
        out.append(&mut chunk);
    }
    out
}

fn reduce_inline<T, M, R>(lo: usize, hi: usize, leaf: usize, map_leaf: &M, reduce: &R) -> T
where
    M: Fn(Range<usize>) -> T + Sync,
    R: Fn(T, T) -> T + Sync,
{
    let n = hi - lo;
    if n <= leaf {
        return map_leaf(lo..hi);
    }
    let mid = lo + n / 2;
    let left = reduce_inline(lo, mid, leaf, map_leaf, reduce);
    let right = reduce_inline(mid, hi, leaf, map_leaf, reduce);
    reduce(left, right)
}

/// Exact number of leaves produced by recursive `mid = lo + n / 2` splitting.
/// At every tree depth, all subtrees have size `s` or `s + 1`, so tracking
/// counts for `(s, c_s)` and `(s + 1, c_{s+1})` runs in `O(log(n / leaf))` time
/// and zero heap allocations.
fn leaf_count(n: usize, leaf: usize) -> usize {
    if n <= leaf {
        return 1;
    }
    let mut s = n;
    let mut c0 = 1usize;
    let mut c1 = 0usize;
    let mut total = 0usize;
    while c0 > 0 || c1 > 0 {
        let mut next_c0 = 0usize;
        let mut next_c1 = 0usize;
        let ns = s / 2;
        if c0 > 0 {
            if s <= leaf {
                total += c0;
            } else {
                let left = s / 2;
                let right = s - left;
                if left == ns {
                    next_c0 += c0;
                } else {
                    next_c1 += c0;
                }
                if right == ns {
                    next_c0 += c0;
                } else {
                    next_c1 += c0;
                }
            }
        }
        if c1 > 0 {
            let s1 = s + 1;
            if s1 <= leaf {
                total += c1;
            } else {
                let left = s1 / 2;
                let right = s1 - left;
                if left == ns {
                    next_c0 += c1;
                } else {
                    next_c1 += c1;
                }
                if right == ns {
                    next_c0 += c1;
                } else {
                    next_c1 += c1;
                }
            }
        }
        s = ns;
        c0 = next_c0;
        c1 = next_c1;
    }
    total
}

/// Computes the exact range of leaf `target_idx` in `O(log(len / leaf))` time
/// with zero heap allocations.
fn leaf_range(len: usize, leaf: usize, mut target_idx: usize) -> Range<usize> {
    let mut lo = 0usize;
    let mut n = len;
    while n > leaf {
        let left_n = n / 2;
        let left_leaves = leaf_count(left_n, leaf);
        if target_idx < left_leaves {
            n = left_n;
        } else {
            target_idx -= left_leaves;
            lo += left_n;
            n -= left_n;
        }
    }
    lo..(lo + n)
}

fn reduce_binary<T>(
    slots: &mut [Option<T>],
    lo: usize,
    hi: usize,
    reduce: &(impl Fn(T, T) -> T + Sync),
) -> T {
    if hi - lo == 1 {
        return slots[lo].take().expect("leaf slot populated");
    }
    let mid = lo + (hi - lo) / 2;
    let left = reduce_binary(slots, lo, mid, reduce);
    let right = reduce_binary(slots, mid, hi, reduce);
    reduce(left, right)
}
