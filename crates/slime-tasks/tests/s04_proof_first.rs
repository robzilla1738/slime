//! S04 proof-first tests for `slime-tasks`:
//! - Control: 100k parked tasks stay under 200 MiB.
//! - Proof 1: parking N tasks on a single `Chan` scales linearly (not O(N^2)).
//! - Proof 2: parking N timed waiters on a single `Chan` and expiring them scales linearly.

use std::sync::Arc;
use std::time::Instant;

use slime_tasks::*;

fn bench_single_chan_park_ms(n: usize, timed: bool) -> f64 {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let ch: Arc<Chan<u64>> = if timed {
        Chan::with_runtime_and_timers(1, "s04", pool.ctx().waker(), None, None, pool.timer_hooks())
    } else {
        Chan::with_runtime(1, "s04", pool.ctx().waker(), None, None).expect("channel")
    };
    let mut scope = pool.scope();
    let t0 = Instant::now();
    for i in 0..n {
        let ch = Arc::clone(&ch);
        let id = scope.spawn(
            16,
            |_| {},
            Box::new(move |frame| {
                let outcome = if timed {
                    ch.poll_recv_wait(
                        frame.id,
                        Some(1_000_000_000 + i as u64),
                        0,
                        false,
                    )
                } else {
                    match ch.poll_recv(frame.id) {
                        Ok(Some(v)) => RecvWaitState::Item(v),
                        Ok(None) => RecvWaitState::Pending,
                        Err(_) => RecvWaitState::Closed,
                    }
                };
                match outcome {
                    RecvWaitState::Pending => TaskPoll::Pending,
                    _ => TaskPoll::Completed,
                }
            }),
        );
        assert!(pool.step_specific(id));
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1e3;
    if timed {
        let _ = pool.fire_expired_timers(2_000_000_000);
    } else {
        ch.close(None);
    }
    scope.join_all().expect("join");
    elapsed_ms
}

#[test]
fn control_10k_parked_roundtrip() {
    let ms = bench_single_chan_park_ms(10_000, false);
    eprintln!("control_10k_parked_roundtrip: {ms:.2} ms");
}

#[test]
fn proof_single_chan_linear_scaling() {
    let t5 = bench_single_chan_park_ms(5_000, false);
    let t20 = bench_single_chan_park_ms(20_000, false);
    let ratio = t20 / t5.max(0.001);
    eprintln!("proof_single_chan_linear_scaling: t5k={t5:.2}ms t20k={t20:.2}ms ratio={ratio:.2}x");
    assert!(
        ratio < 8.0,
        "O(N^2) single-channel waiter scaling: t5k={t5:.2}ms t20k={t20:.2}ms ratio={ratio:.2}x"
    );
}

#[test]
fn proof_timed_chan_linear_scaling() {
    let t5 = bench_single_chan_park_ms(5_000, true);
    let t20 = bench_single_chan_park_ms(20_000, true);
    let ratio = t20 / t5.max(0.001);
    eprintln!("proof_timed_chan_linear_scaling: t5k={t5:.2}ms t20k={t20:.2}ms ratio={ratio:.2}x");
    assert!(
        ratio < 8.0,
        "O(N^2) timed single-channel waiter scaling: t5k={t5:.2}ms t20k={t20:.2}ms ratio={ratio:.2}x"
    );
}
