//! Independent blind adversarial review tests for S04 (`slime-tasks`).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slime_tasks::{
    Chan, PoolStats, ScheduleMode, TaskError, TaskPoll, TaskPriority, TaskPool,
};

/// Defect probe R1: push_ready / push_yielded call ready_count.fetch_add(1)
/// AFTER releasing the queue mutex, letting a thief pop and fetch_sub(1) first
/// and wrap ready_count to usize::MAX.
#[test]
fn r1_concurrent_ready_count_no_underflow() {
    let pool = Arc::new(TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None));
    let stop = Arc::new(AtomicBool::new(false));
    let bad = Arc::new(Mutex::new(None::<PoolStats>));

    let observer_pool = Arc::clone(&pool);
    let observer_stop = Arc::clone(&stop);
    let observer_bad = Arc::clone(&bad);
    let observer = std::thread::spawn(move || {
        while !observer_stop.load(Ordering::Acquire) {
            let st = observer_pool.stats();
            if st.ready > 100_000 || st.runnable > 100_000 || st.parked > 100_000 || st.running > 100_000 {
                *observer_bad.lock().expect("bad lock") = Some(st);
                break;
            }
        }
    });

    for _ in 0..80 {
        let mut scope = pool.scope();
        for _ in 0..128 {
            scope.spawn(
                0,
                |_| {},
                Box::new(|frame| {
                    if frame.state_tag < 8 {
                        frame.state_tag += 1;
                        TaskPoll::Yielded
                    } else {
                        TaskPoll::Completed
                    }
                }),
            );
        }
        assert_eq!(scope.join_all(), Ok(()));
    }

    stop.store(true, Ordering::Release);
    observer.join().expect("observer join");

    if let Some(st) = *bad.lock().expect("bad lock") {
        panic!("ready/runnable/parked counter underflowed or corrupted: {st:?}");
    }
    let end = pool.stats();
    assert_eq!((end.ready, end.parked, end.running, end.runnable, end.live), (0, 0, 0, 0, 0));
}

/// Defect probe R2: ScheduleMode::Seeded ignores fair_burst, so a single
/// continuously yielding High task starves Low/Normal forever.
#[test]
fn r2_seeded_mode_high_priority_does_not_starve_low() {
    let pool = TaskPool::new(ScheduleMode::Seeded { seed: 42 }, None);
    let mut scope = pool.scope();
    let low_ran = Arc::new(AtomicBool::new(false));
    let low_ran_c = Arc::clone(&low_ran);
    let high_steps = Arc::new(AtomicUsize::new(0));
    let high_steps_c = Arc::clone(&high_steps);
    let low_ran_h = Arc::clone(&low_ran);

    scope.spawn_with_priority(
        0,
        TaskPriority::High,
        |_| {},
        Box::new(move |_| {
            let n = high_steps_c.fetch_add(1, Ordering::Relaxed);
            if low_ran_h.load(Ordering::Relaxed) || n >= 256 {
                TaskPoll::Completed
            } else {
                TaskPoll::Yielded
            }
        }),
    );
    scope.spawn_with_priority(
        0,
        TaskPriority::Low,
        |_| {},
        Box::new(move |_| {
            low_ran_c.store(true, Ordering::Relaxed);
            TaskPoll::Completed
        }),
    );
    assert_eq!(scope.join_all(), Ok(()));
    assert!(
        high_steps.load(Ordering::Relaxed) < 256,
        "Low priority task was starved for all {} consecutive High steps in Seeded mode (fair_burst ignored!)",
        high_steps.load(Ordering::Relaxed)
    );
}

/// Defect probe R3: pop_fair resets fair_burst = 0 for Normal, so a single
/// continuously yielding Normal task starves Low forever.
#[test]
fn r3_normal_priority_does_not_starve_low() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let mut scope = pool.scope();
    let low_ran = Arc::new(AtomicBool::new(false));
    let low_ran_c = Arc::clone(&low_ran);
    let norm_steps = Arc::new(AtomicUsize::new(0));
    let norm_steps_c = Arc::clone(&norm_steps);
    let low_ran_n = Arc::clone(&low_ran);

    scope.spawn_with_priority(
        0,
        TaskPriority::Normal,
        |_| {},
        Box::new(move |_| {
            let n = norm_steps_c.fetch_add(1, Ordering::Relaxed);
            if low_ran_n.load(Ordering::Relaxed) || n >= 256 {
                TaskPoll::Completed
            } else {
                TaskPoll::Yielded
            }
        }),
    );
    scope.spawn_with_priority(
        0,
        TaskPriority::Low,
        |_| {},
        Box::new(move |_| {
            low_ran_c.store(true, Ordering::Relaxed);
            TaskPoll::Completed
        }),
    );
    assert_eq!(scope.join_all(), Ok(()));
    assert!(
        norm_steps.load(Ordering::Relaxed) < 256,
        "Low priority task was starved for all {} consecutive Normal steps (pop_fair resets fair_burst!)",
        norm_steps.load(Ordering::Relaxed)
    );
}

/// R4: Same seed reproduces identical execution order; different seeds complete cleanly.
#[test]
fn r4_seeded_determinism_and_stats_lifecycle() {
    let run_trace = |seed: u64| -> Vec<u64> {
        let pool = TaskPool::new(ScheduleMode::Seeded { seed }, None);
        let mut scope = pool.scope();
        let trace = Arc::new(Mutex::new(Vec::new()));
        for i in 0..32u64 {
            let t = Arc::clone(&trace);
            scope.spawn(
                24,
                |_| {},
                Box::new(move |frame| {
                    if frame.state_tag == 0 {
                        frame.state_tag = 1;
                        t.lock().expect("trace lock").push(i);
                        TaskPoll::Yielded
                    } else {
                        t.lock().expect("trace lock").push(100 + i);
                        TaskPoll::Completed
                    }
                }),
            );
        }
        let pre = pool.stats();
        assert_eq!((pre.ready, pre.parked, pre.runnable, pre.live), (32, 0, 32, 32));
        assert_eq!(scope.join_all(), Ok(()));
        let post = pool.stats();
        assert_eq!((post.ready, post.parked, post.running, post.runnable, post.live), (0, 0, 0, 0, 0));
        assert!(post.total_switches >= 64);
        drop(scope);
        let after_drop = pool.stats();
        assert_eq!(after_drop.committed_bytes, 0);
        let out = trace.lock().expect("trace lock").clone();
        out
    };

    let t1 = run_trace(0xdead_beef);
    for _ in 0..4 {
        assert_eq!(run_trace(0xdead_beef), t1);
    }
    let t_other = run_trace(0x1234_5678);
    assert_eq!(t_other.len(), 64);
    assert_ne!(t1, t_other, "different seeds should explore distinct schedules");
}

/// R5: Scope dropped without join_all cancels & joins cleanly with zero leaked stats.
#[test]
fn r5_drop_unjoined_scope_and_trap_stats() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 2 }, None);
    let ch = Chan::<u64>::with_runtime(1, "r5", pool.ctx().waker(), Some(pool.ctx().wait_graph()), None).expect("chan");
    {
        let scope = pool.scope();
        for _ in 0..16 {
            let c = Arc::clone(&ch);
            scope.spawn(
                16,
                |_| {},
                Box::new(move |frame| {
                    if frame.cancelled {
                        return TaskPoll::Cancelled;
                    }
                    match c.poll_recv(frame.id) {
                        Ok(Some(_)) => TaskPoll::Completed,
                        Ok(None) => TaskPoll::Pending,
                        Err(_) => TaskPoll::Cancelled,
                    }
                }),
            );
        }
        let dl = Instant::now() + Duration::from_secs(2);
        while pool.stats().parked < 16 && Instant::now() < dl {
            std::thread::yield_now();
        }
        assert_eq!(pool.stats().parked, 16);
        /* drop scope without join_all */
    }
    let st = pool.stats();
    assert_eq!((st.ready, st.parked, st.running, st.runnable, st.live, st.committed_bytes), (0, 0, 0, 0, 0, 0));

    let mut trap_scope = pool.scope();
    trap_scope.spawn(0, |_| {}, Box::new(|_| TaskPoll::Trapped("boom".into())));
    assert!(matches!(trap_scope.join_all(), Err(TaskError::Trapped(_))));
    drop(trap_scope);
    let st2 = pool.stats();
    assert_eq!((st2.ready, st2.parked, st2.running, st2.runnable, st2.live, st2.committed_bytes), (0, 0, 0, 0, 0, 0));
}

/// R6: Channel WaitQueue & deadline heap repeated deadline flip, cancel, close, and FIFO order.
#[test]
fn r6_chan_waitqueue_deadline_flips_and_fifo() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let ch = Chan::<u64>::rendezvous_with_runtime("r6", pool.ctx().waker(), Some(pool.ctx().wait_graph()), None, None);
    let mut ids = Vec::new();
    for i in 0..200u64 {
        let id = pool.reserve_task_id();
        ids.push(id);
        let st = ch.poll_recv_wait(id, Some(10_000 - i * 10), 0, false);
        assert!(matches!(st, slime_tasks::RecvWaitState::Pending));
    }
    /* Update deadlines repeatedly */
    for (k, &id) in ids.iter().enumerate() {
        let new_dl = if k % 2 == 0 { None } else { Some(500) };
        let st = ch.poll_recv_wait(id, new_dl, 0, false);
        assert!(matches!(st, slime_tasks::RecvWaitState::Pending));
    }
    /* Expire the odd ones with dl=500 */
    let expired = ch.expire_waiters(600);
    assert_eq!(expired.len(), 100);
    /* Remaining 100 even waiters must receive strictly in FIFO order */
    for k in (0..200).step_by(2) {
        let _ = ch.try_send(k as u64);
    }
    for k in (0..200).step_by(2) {
        let st = ch.poll_recv_wait(ids[k], None, 700, false);
        assert_eq!(st, slime_tasks::RecvWaitState::Item(k as u64));
    }
    ch.close(None);
}
