//! S07 proof-first baseline tests (committed prior to S07 implementation).
//!
//! Controls pass on base `1201c701`; proofs demonstrate the real missing
//! composition behavior before our fix.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use slime_tasks::{Chan, ScheduleMode, TaskPool, TaskPoll};

#[test]
fn control_flat_scope_cancel_and_join_cleans_up() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 2 }, None);
    let scope = pool.scope();
    let cleaned = Arc::new(AtomicBool::new(false));
    let cleaned_c = Arc::clone(&cleaned);
    let parked = Arc::new(AtomicBool::new(false));
    let parked_c = Arc::clone(&parked);

    scope.spawn(
        0,
        move |frame| {
            frame.register_on_cancel(
                1,
                "res",
                Box::new(move |_| cleaned_c.store(true, Ordering::Release)),
            );
        },
        Box::new(move |frame| {
            if frame.cancelled {
                return TaskPoll::Cancelled;
            }
            parked_c.store(true, Ordering::Release);
            TaskPoll::Pending
        }),
    );

    let wait_start = Instant::now();
    while !parked.load(Ordering::Acquire) && wait_start.elapsed() < Duration::from_secs(2) {
        std::thread::yield_now();
    }
    assert!(parked.load(Ordering::Acquire));

    scope.cancel_all();
    drop(scope);

    assert!(cleaned.load(Ordering::Acquire));
    assert_eq!(pool.stats().live, 0);
    assert_eq!(pool.stats().parked, 0);
}

#[test]
fn control_trapped_child_cancels_sibling_no_detached_task() {
    // Control/invariant: trapping sibling cancels peer and runs cleanup.
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 2 }, None);
    let mut scope = pool.scope();
    let cleaned = Arc::new(AtomicBool::new(false));
    let cleaned_c = Arc::clone(&cleaned);
    let ch = Chan::<u64>::with_runtime(
        1,
        "wait",
        pool.wake_callback(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .expect("chan");
    let ch_c = Arc::clone(&ch);

    scope.spawn(
        0,
        move |frame| {
            frame.register_on_cancel(
                1,
                "peer",
                Box::new(move |_| cleaned_c.store(true, Ordering::Release)),
            );
        },
        Box::new(move |frame| {
            if frame.cancelled {
                return TaskPoll::Cancelled;
            }
            match ch_c.poll_recv_wait(frame.id, None, 0, frame.cancelled) {
                slime_tasks::RecvWaitState::Pending => TaskPoll::Pending,
                slime_tasks::RecvWaitState::Cancelled => TaskPoll::Cancelled,
                _ => TaskPoll::Completed,
            }
        }),
    );
    scope.spawn(0, |_| {}, Box::new(|_| TaskPoll::Trapped("boom".into())));

    let res = scope.join_all();
    assert!(res.is_err());
    assert!(cleaned.load(Ordering::Acquire));
    assert_eq!(pool.stats().live, 0);
}
