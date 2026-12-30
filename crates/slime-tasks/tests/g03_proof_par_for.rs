//! Proof-first baseline control and unbounded-worker proof for `slime_tasks::par_for_reduce`.

use std::collections::HashSet;
use std::sync::Mutex;
use std::thread::{self, ThreadId};
use std::time::Duration;

#[test]
fn control_par_for_reduce_bit_exact_f64_across_1_2_4_threads() {
    let ref_bits = slime_tasks::par_for_reduce(
        1,
        2048,
        64,
        0.0f64,
        |r| r.fold(0.0f64, |acc, i| acc + 1.0f64 / (i as f64 + 1.0f64)),
        |a, b| a + b,
    )
    .to_bits();
    for threads in [2usize, 4] {
        let bits = slime_tasks::par_for_reduce(
            threads,
            2048,
            64,
            0.0f64,
            |r| r.fold(0.0f64, |acc, i| acc + 1.0f64 / (i as f64 + 1.0f64)),
            |a, b| a + b,
        )
        .to_bits();
        assert_eq!(bits, ref_bits, "mismatch at threads={threads}");
    }
}

#[test]
fn proof_par_for_reduce_bounds_worker_threads() {
    let seen = Mutex::new(HashSet::<ThreadId>::new());
    let total = slime_tasks::par_for_reduce(
        128,
        128,
        1,
        0u64,
        |r| {
            let tid = thread::current().id();
            seen.lock().expect("lock seen").insert(tid);
            thread::sleep(Duration::from_millis(20));
            r.start as u64
        },
        |a, b| a + b,
    );
    let distinct_workers = seen.lock().expect("lock seen").len();
    assert_eq!(total, 128 * 127 / 2);
    assert!(
        distinct_workers <= 64,
        "par_for_reduce spawned {distinct_workers} distinct worker threads for threads=128 (expected bounded schedule <= 64)"
    );
}
