//! Integration tests for `slime-tasks` trap containment and lock poisoning (`C04`).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use slime_tasks::{
    IsolatedScope, Lock, TaskError, TaskFailureError, TaskId, TaskOutcome, TrapKind,
};

#[test]
fn thousand_tasks_isolate_every_trap_kind_and_run_lifo_cleanup() {
    let kinds = [
        (1u32, TrapKind::IntegerOverflow),
        (2, TrapKind::DivideByZero),
        (3, TrapKind::OutOfBounds),
        (4, TrapKind::StaleHandle),
        (5, TrapKind::Panic),
        (6, TrapKind::AssertFailed),
        (7, TrapKind::OutOfMemory),
        (8, TrapKind::Unreachable),
        (10, TrapKind::Alignment),
        (11, TrapKind::WrongTable),
        (13, TrapKind::InvalidEnumTag),
        (15, TrapKind::InvalidRefinement),
        (7, TrapKind::StackLimit),
        (3, TrapKind::NullOrBadDeref),
    ];

    for (idx, &(code, kind)) in kinds.iter().enumerate() {
        let fault_idx = (idx * 73 + 11) % 1000;
        let expected_line = 100 + idx as u32;
        let cleanup_log = Arc::new(Mutex::new(Vec::<u32>::new()));
        let mut scope = IsolatedScope::new(None);
        let mut handles = Vec::with_capacity(1000);

        for i in 0..1000usize {
            let log = Arc::clone(&cleanup_log);
            let h = scope.spawn(move |ctx| {
                let mut v = Vec::with_capacity(8);
                v.push(i as u64);
                if i == fault_idx {
                    let l1 = Arc::clone(&log);
                    let l2 = Arc::clone(&log);
                    let l3 = Arc::clone(&log);
                    ctx.on_cleanup(move || {
                        l1.lock().expect("log").push(1);
                        Ok(())
                    });
                    ctx.on_cleanup(move || {
                        l2.lock().expect("log").push(2);
                        Ok(())
                    });
                    ctx.on_cleanup(move || {
                        l3.lock().expect("log").push(3);
                        Ok(())
                    });
                    return Err(Box::new(TaskFailureError::new(
                        ctx.task_id(),
                        code,
                        kind,
                        "worker.slime",
                        expected_line,
                        9,
                        "busy_task",
                        format!("fault {}", kind.as_str()),
                    )));
                }
                Ok(v[0].wrapping_mul(3).wrapping_add(7))
            });
            handles.push(h);
        }

        scope.join_all(4);

        let mut ok_count = 0usize;
        let mut fail_count = 0usize;
        for (i, h) in handles.iter().enumerate() {
            match h.take_outcome().expect("outcome") {
                TaskOutcome::Ok(val) => {
                    assert_ne!(i, fault_idx);
                    assert_eq!(val, (i as u64).wrapping_mul(3).wrapping_add(7));
                    ok_count += 1;
                }
                TaskOutcome::Failed(err) => {
                    assert_eq!(i, fault_idx);
                    assert_eq!(err.trap_code, code);
                    assert_eq!(err.kind, kind);
                    assert_eq!(err.source_file, "worker.slime");
                    assert_eq!(err.source_line, expected_line);
                    assert_eq!(err.cleanup_ran, 3);
                    assert!(err.cleanup_trap.is_none());
                    fail_count += 1;
                }
            }
        }
        assert_eq!(ok_count, 999);
        assert_eq!(fail_count, 1);
        assert_eq!(*cleanup_log.lock().expect("log"), vec![3, 2, 1]);
    }
}

#[test]
fn double_trap_during_cleanup_runs_remaining_cleanups_and_keeps_primary() {
    let order = Arc::new(Mutex::new(Vec::<u32>::new()));
    let mut scope = IsolatedScope::new(None);
    let mut handles = Vec::with_capacity(1000);

    for i in 0..1000usize {
        let ord = Arc::clone(&order);
        handles.push(scope.spawn(move |ctx| {
            if i == 500 {
                let o1 = Arc::clone(&ord);
                let o2 = Arc::clone(&ord);
                let o3 = Arc::clone(&ord);
                ctx.on_cleanup(move || {
                    o1.lock().expect("o1").push(1);
                    Ok(())
                });
                ctx.on_cleanup(move || {
                    o2.lock().expect("o2").push(2);
                    Err(Box::new(TaskFailureError::new(
                        TaskId(501),
                        6,
                        TrapKind::AssertFailed,
                        "drop.slime",
                        88,
                        3,
                        "drop_guard",
                        "cleanup boom",
                    )))
                });
                ctx.on_cleanup(move || {
                    o3.lock().expect("o3").push(3);
                    Ok(())
                });
                return Err(Box::new(TaskFailureError::new(
                    ctx.task_id(),
                    2,
                    TrapKind::DivideByZero,
                    "task.slime",
                    19,
                    5,
                    "work",
                    "x / 0",
                )));
            }
            Ok(i)
        }));
    }

    scope.join_all(4);

    let mut ok = 0usize;
    for (i, h) in handles.iter().enumerate() {
        match h.take_outcome().expect("outcome") {
            TaskOutcome::Ok(v) => {
                assert_eq!(v, i);
                ok += 1;
            }
            TaskOutcome::Failed(err) => {
                assert_eq!(i, 500);
                assert_eq!(err.trap_code, 2);
                assert_eq!(err.kind, TrapKind::DivideByZero);
                assert_eq!(err.source_line, 19);
                assert_eq!(err.cleanup_ran, 3);
                let ct = err.cleanup_trap.expect("cleanup trap recorded");
                assert_eq!(ct.trap_code, 6);
                assert_eq!(ct.source_line, 88);
                assert_eq!(ct.remaining_cleanups_ran, 1);
            }
        }
    }
    assert_eq!(ok, 999);
    assert_eq!(*order.lock().expect("ord"), vec![3, 2, 1]);
}

#[test]
fn trap_while_holding_lock_poisons_it_and_wakes_waiters_without_deadlock() {
    let lock = Lock::new(10u64, "shared", None, None, None);
    let waiter_started = Arc::new(AtomicBool::new(false));
    let holder_acquired = Arc::new(AtomicBool::new(false));
    let waiter_saw_poison = Arc::new(AtomicUsize::new(0));

    let l_hold = Arc::clone(&lock);
    let l_wait = Arc::clone(&lock);
    let ws_h = Arc::clone(&waiter_started);
    let ha_h = Arc::clone(&holder_acquired);
    let ws_w = Arc::clone(&waiter_started);
    let ha_w = Arc::clone(&holder_acquired);
    let wp = Arc::clone(&waiter_saw_poison);

    let mut scope = IsolatedScope::new(None);
    let holder = scope.spawn(move |ctx| {
        ctx.acquire_lock(&l_hold).expect("acquire");
        l_hold
            .with_owner(ctx.task_id(), |v| *v = 999)
            .expect("write");
        ha_h.store(true, Ordering::Release);
        while !ws_h.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        Err::<(), _>(Box::new(TaskFailureError::new(
            ctx.task_id(),
            3,
            TrapKind::OutOfBounds,
            "lock_task.slime",
            54,
            12,
            "mutate_under_lock",
            "index 4 >= len 2",
        )))
    });
    let waiter = scope.spawn(move |ctx| {
        while !ha_w.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        ws_w.store(true, Ordering::Release);
        match ctx.acquire_lock(&l_wait) {
            Err(TaskError::LockPoisoned(info)) => {
                assert_eq!(info.trap_code, 3);
                assert_eq!(info.source_file, "lock_task.slime");
                assert_eq!(info.source_line, 54);
                wp.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            other => panic!("expected LockPoisoned, got {other:?}"),
        }
    });

    scope.join_all(2);

    let err = holder.take_outcome().expect("holder").into_result().expect_err("fault");
    assert_eq!(err.poisoned_locks, vec![lock.id().0]);
    assert!(waiter.take_outcome().expect("waiter").is_ok());
    assert_eq!(waiter_saw_poison.load(Ordering::Relaxed), 1);
    let poison = lock.is_poisoned().expect("poisoned");
    assert_eq!(poison.source_line, 54);
}

#[test]
fn thousand_tasks_nested_scopes_and_multiple_locks_release_lifo_poisoned() {
    let lock_a = Lock::new(1u64, "A", None, None, None);
    let lock_b = Lock::new(2u64, "B", None, None, None);
    let waiter_errors = Arc::new(AtomicUsize::new(0));

    let mut outer = IsolatedScope::new(None);
    let mut handles = Vec::with_capacity(1000);
    for i in 0..1000usize {
        let la = Arc::clone(&lock_a);
        let lb = Arc::clone(&lock_b);
        let we = Arc::clone(&waiter_errors);
        handles.push(outer.spawn(move |ctx| {
            if i == 0 {
                ctx.acquire_lock(&la).expect("acquire A");
                ctx.acquire_lock(&lb).expect("acquire B");
                let mut inner = IsolatedScope::new(None);
                let child = inner.spawn(|c| {
                    Err::<(), _>(Box::new(TaskFailureError::new(
                        c.task_id(),
                        1,
                        TrapKind::IntegerOverflow,
                        "child.slime",
                        77,
                        4,
                        "inner",
                        "i64 overflow",
                    )))
                });
                inner.join_all(1);
                let child_err = child.take_outcome().expect("child").into_result().expect_err("err");
                assert_eq!(child_err.source_line, 77);
                return Err(Box::new(TaskFailureError::new(
                    ctx.task_id(),
                    child_err.trap_code,
                    TrapKind::IntegerOverflow,
                    "parent.slime",
                    33,
                    8,
                    "outer_holder",
                    child_err.message,
                )));
            }
            if i <= 10 {
                let target = if i % 2 == 0 { &la } else { &lb };
                match ctx.acquire_lock(target) {
                    Ok(()) => {
                        let _ = ctx.release_lock(target);
                    }
                    Err(TaskError::LockPoisoned(_)) => {
                        we.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(other) => panic!("unexpected lock error: {other:?}"),
                }
            }
            Ok(i * 2)
        }));
    }

    outer.join_all(4);
    let mut ok = 0usize;
    let mut failed = 0usize;
    for (i, h) in handles.iter().enumerate() {
        match h.take_outcome().expect("outcome") {
            TaskOutcome::Ok(v) => {
                assert_eq!(v, i * 2);
                ok += 1;
            }
            TaskOutcome::Failed(err) => {
                assert_eq!(i, 0);
                assert_eq!(err.poisoned_locks, vec![lock_b.id().0, lock_a.id().0]);
                failed += 1;
            }
        }
    }
    assert_eq!(ok, 999);
    assert_eq!(failed, 1);
    assert!(lock_a.is_poisoned().is_some());
    assert!(lock_b.is_poisoned().is_some());
}

#[test]
fn poll_acquire_checked_never_grants_poisoned_lock_under_contention() {
    let mut granted_after_poison = 0usize;
    for iter in 0..2000usize {
        let lock = Lock::new(iter as u64, "race", None, None, None);
        assert!(lock.poll_acquire_checked(TaskId(1)).expect("initial acquire"));
        let l_rel = Arc::clone(&lock);
        let l_wait = Arc::clone(&lock);
        let h_rel = std::thread::spawn(move || {
            let _ = l_rel.release_poisoned(
                TaskId(1),
                slime_tasks::LockPoisonInfo {
                    lock_id: l_rel.id().0,
                    poisoned_by_task: TaskId(1),
                    trap_code: 3,
                    source_file: "race.slime".into(),
                    source_line: 17,
                    message: "boom".into(),
                },
            );
        });
        let h_wait = std::thread::spawn(move || l_wait.poll_acquire_checked(TaskId(2)));
        h_rel.join().expect("rel");
        let res = h_wait.join().expect("wait");
        if matches!(res, Ok(true)) && lock.is_poisoned().is_some() {
            granted_after_poison += 1;
        }
    }
    assert_eq!(granted_after_poison, 0);
}
