//! Independent blind adversarial tests for `slime-tasks` containment (`C04`).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};

use slime_tasks::{
    IsolatedScope, Lock, TaskError, TaskFailureError, TaskId, TaskOutcome, TrapKind,
};

#[test]
fn review_nested_scopes_and_multi_lock_different_orders_lifo_poison() {
    let l1 = Lock::new(10u64, "L1", None, None, None);
    let l2 = Lock::new(20u64, "L2", None, None, None);
    let l3 = Lock::new(30u64, "L3", None, None, None);

    let mut outer = IsolatedScope::new(None);
    let l1_a = Arc::clone(&l1);
    let l2_a = Arc::clone(&l2);
    let l3_a = Arc::clone(&l3);
    let h_fault = outer.spawn(move |ctx| {
        ctx.acquire_lock(&l1_a).expect("L1");
        ctx.acquire_lock(&l2_a).expect("L2");
        ctx.acquire_lock(&l3_a).expect("L3");
        let mut mid = IsolatedScope::new(None);
        let child = mid.spawn(|mctx| {
            let mut inner = IsolatedScope::new(None);
            let leaf = inner.spawn(|lctx| {
                Err::<(), _>(Box::new(TaskFailureError::new(
                    lctx.task_id(),
                    2,
                    TrapKind::DivideByZero,
                    "leaf.slime",
                    42,
                    3,
                    "leaf",
                    "div 0",
                )))
            });
            inner.join_all(1);
            let le = leaf.take_outcome().expect("leaf").into_result().expect_err("leaf err");
            Err::<(), _>(Box::new(TaskFailureError::new(
                mctx.task_id(),
                le.trap_code,
                le.kind,
                le.source_file,
                le.source_line,
                le.source_col,
                "mid",
                le.message,
            )))
        });
        mid.join_all(1);
        let ce = child.take_outcome().expect("child").into_result().expect_err("child err");
        Err::<(), _>(ce)
    });
    outer.join_all(1);

    let err = h_fault.take_outcome().expect("fault").into_result().expect_err("fault err");
    assert_eq!(err.source_file, "leaf.slime");
    assert_eq!(err.source_line, 42);
    assert_eq!(
        err.poisoned_locks,
        vec![l3.id().0, l2.id().0, l1.id().0],
        "locks must release/poison strictly in LIFO order"
    );

    // Reverse-order acquirer must observe poison on every lock without deadlock.
    let mut after = IsolatedScope::new(None);
    let probes: Vec<_> = [Arc::clone(&l3), Arc::clone(&l2), Arc::clone(&l1)]
        .into_iter()
        .map(|lk| {
            after.spawn(move |ctx| match ctx.acquire_lock(&lk) {
                Err(TaskError::LockPoisoned(info)) => {
                    assert_eq!(info.trap_code, 2);
                    assert_eq!(info.source_line, 42);
                    Ok(())
                }
                other => panic!("expected LockPoisoned on {:?}, got {other:?}", lk.id()),
            })
        })
        .collect();
    after.join_all(3);
    for p in probes {
        assert!(p.take_outcome().expect("probe").is_ok());
    }
}

#[test]
fn review_ok_body_with_double_cleanup_trap_poisons_held_locks_and_runs_all() {
    let lock_a = Lock::new(1u64, "A", None, None, None);
    let lock_b = Lock::new(2u64, "B", None, None, None);
    let log = Arc::new(Mutex::new(Vec::<u32>::new()));

    let la = Arc::clone(&lock_a);
    let lb = Arc::clone(&lock_b);
    let lg = Arc::clone(&log);

    let mut scope = IsolatedScope::new(None);
    let h = scope.spawn(move |ctx| {
        ctx.acquire_lock(&la).expect("A");
        ctx.acquire_lock(&lb).expect("B");
        let l1 = Arc::clone(&lg);
        let l2 = Arc::clone(&lg);
        let l3 = Arc::clone(&lg);
        ctx.on_cleanup(move || {
            l1.lock().expect("l1").push(1);
            Ok(())
        });
        ctx.on_cleanup(move || {
            l2.lock().expect("l2").push(2);
            panic!("second cleanup panic");
        });
        ctx.on_cleanup(move || {
            l3.lock().expect("l3").push(3);
            Err(Box::new(TaskFailureError::new(
                TaskId(1),
                3,
                TrapKind::OutOfBounds,
                "drop3.slime",
                91,
                1,
                "drop3",
                "first cleanup trap",
            )))
        });
        // Body itself returns Ok while holding both locks.
        Ok(123u64)
    });
    scope.join_all(1);

    let err = h.take_outcome().expect("h").into_result().expect_err("h err");
    assert_eq!(*log.lock().expect("log"), vec![3, 2, 1]);
    assert_eq!(err.kind, TrapKind::CleanupTrap);
    assert_eq!(err.trap_code, 3);
    assert_eq!(err.source_line, 91);
    assert_eq!(err.cleanup_ran, 3);
    let ct = err.cleanup_trap.expect("cleanup trap recorded");
    assert_eq!(ct.remaining_cleanups_ran, 2);
    assert_eq!(err.poisoned_locks, vec![lock_b.id().0, lock_a.id().0]);
    assert!(lock_a.is_poisoned().is_some());
    assert!(lock_b.is_poisoned().is_some());
}

#[test]
fn review_poll_acquire_checked_toctou_never_grants_poisoned_lock() {
    // Hammer the window between dropping `st` in `poll_acquire_checked` and calling
    // `poll_acquire` (crates/slime-tasks/src/sync.rs:1719-1731).
    let races_won_by_waiter = Arc::new(AtomicUsize::new(0));
    for iter in 0..2000u64 {
        let lock = Lock::new(0u64, "toctou", None, None, None);
        let holder_id = TaskId(1);
        assert!(lock.poll_acquire(holder_id));
        let barrier = Arc::new(Barrier::new(5));
        let done = Arc::new(AtomicBool::new(false));
        let leaked = Arc::clone(&races_won_by_waiter);

        std::thread::scope(|s| {
            let lk_h = Arc::clone(&lock);
            let b_h = Arc::clone(&barrier);
            let d_h = Arc::clone(&done);
            s.spawn(move || {
                b_h.wait();
                let _ = lk_h.release_poisoned(
                    holder_id,
                    slime_tasks::LockPoisonInfo {
                        lock_id: lk_h.id().0,
                        poisoned_by_task: holder_id,
                        trap_code: 3,
                        source_file: "holder.slime".into(),
                        source_line: 10 + iter as u32,
                        message: "boom".into(),
                    },
                );
                d_h.store(true, Ordering::Release);
            });

            for w in 0..4u64 {
                let lk_w = Arc::clone(&lock);
                let b_w = Arc::clone(&barrier);
                let d_w = Arc::clone(&done);
                let leaked_w = Arc::clone(&leaked);
                s.spawn(move || {
                    let tid = TaskId(10 + w);
                    b_w.wait();
                    loop {
                        match lk_w.poll_acquire_checked(tid) {
                            Ok(true) => {
                                // A lock that is already poisoned must NEVER be granted.
                                if lk_w.is_poisoned().is_some() {
                                    leaked_w.fetch_add(1, Ordering::Relaxed);
                                }
                                let _ = lk_w.release(tid);
                                break;
                            }
                            Ok(false) => {
                                if d_w.load(Ordering::Acquire) {
                                    std::thread::yield_now();
                                }
                            }
                            Err(TaskError::LockPoisoned(_)) => break,
                            Err(other) => panic!("unexpected err: {other:?}"),
                        }
                    }
                });
            }
        });
    }
    let bad = races_won_by_waiter.load(Ordering::Relaxed);
    assert_eq!(
        bad, 0,
        "TOCTOU in Lock::poll_acquire_checked granted a poisoned lock {bad}/2000 times"
    );
}

#[test]
fn review_thousand_tasks_zero_cross_task_corruption_with_shared_healthy_lock() {
    let healthy = Lock::new(0u64, "healthy_counter", None, None, None);
    let mut scope = IsolatedScope::new(None);
    let mut handles = Vec::with_capacity(1000);
    for i in 0..1000u64 {
        let lk = Arc::clone(&healthy);
        handles.push(scope.spawn(move |ctx| {
            if i == 777 {
                return Err(Box::new(TaskFailureError::new(
                    ctx.task_id(),
                    1,
                    TrapKind::IntegerOverflow,
                    "boom.slime",
                    77,
                    1,
                    "bad",
                    "overflow",
                )));
            }
            ctx.with_lock(&lk, |v| {
                *v += i + 1;
                Ok(i + 1)
            })
        }));
    }
    scope.join_all(4);
    let mut ok = 0usize;
    let mut fail = 0usize;
    for (i, h) in handles.iter().enumerate() {
        match h.take_outcome().expect("outcome") {
            TaskOutcome::Ok(v) => {
                assert_eq!(v, i as u64 + 1);
                ok += 1;
            }
            TaskOutcome::Failed(e) => {
                assert_eq!(i, 777);
                assert_eq!(e.source_line, 77);
                fail += 1;
            }
        }
    }
    assert_eq!((ok, fail), (999, 1));
    assert!(healthy.is_poisoned().is_none());
    assert!(healthy.poll_acquire(TaskId(9999)));
    let total = healthy.with_owner(TaskId(9999), |v| *v).expect("total");
    let expected: u64 = (0..1000u64).filter(|&i| i != 777).map(|i| i + 1).sum();
    assert_eq!(total, expected);
}
