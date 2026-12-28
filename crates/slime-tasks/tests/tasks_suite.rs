//! T12 Phase A verification suite: 100k parked tasks RSS, bit-exact `par_for_reduce`,
//! `@on_cancel` reverse unwind on sibling trap, MPMC `Chan` / ticket `Lock` stress,
//! and 2-task / 4-task deadlock cycle detection.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use slime_tasks::*;

#[test]
fn frame_projections_are_bounds_checked_and_movable() {
    let mut f = TaskFrame::new(TaskId(7), 20);
    let s0 = FrameRef::new(0, 0);
    let s1 = FrameRef::new(1, 4);
    let s2 = FrameRef::new(2, 12);
    f.write_u32(s0, 0xDEAD_BEEF).expect("u32");
    f.write_u64(s1, 0x0123_4567_89AB_CDEF).expect("u64");
    f.write_f64(s2, std::f64::consts::PI).expect("f64");

    // Moving the frame value invalidates zero interior pointers.
    let moved = f;
    assert_eq!(moved.read_u32(s0).expect("u32"), 0xDEAD_BEEF);
    assert_eq!(moved.read_u64(s1).expect("u64"), 0x0123_4567_89AB_CDEF);
    assert_eq!(moved.read_f64(s2).expect("f64").to_bits(), std::f64::consts::PI.to_bits());
    assert!(matches!(
        moved.read_u64(FrameRef::new(3, 16)),
        Err(TaskError::FrameBounds { .. })
    ));
}

#[test]
fn cancellation_unwinds_live_field_before_join() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    for poll in [TaskPoll::Cancelled, TaskPoll::Pending, TaskPoll::Yielded, TaskPoll::Completed] {
        let mut scope = pool.scope();
        let field = FrameRef::new(1, 4);
        let observed = Arc::new(Mutex::new(Vec::new()));
        let outcome = poll.clone();
        let reader = scope.spawn(
            8,
            |frame| {
                frame.write_u32(field, 41).expect("owner field");
                for slot in 1..=3 {
                    let observed = Arc::clone(&observed);
                    frame.register_on_cancel(slot, "view", Box::new(move |frame| {
                        let value = frame.read_u32(field).expect("live field");
                        observed.lock().expect("cleanup log").push((slot, value));
                    }));
                }
                assert!(frame.disarm_on_cancel(2));
            },
            Box::new(move |_| outcome.clone()),
        );
        assert!(pool.step_specific(reader));
        if matches!(poll, TaskPoll::Pending | TaskPoll::Yielded) {
            let fail = scope.spawn(0, |_| {}, Box::new(|_| TaskPoll::Trapped("child".into())));
            assert!(pool.step_specific(fail));
            // A trap can land while the parent is still registering siblings.
            let late = scope.spawn(0, |_| {}, Box::new(|_| panic!("ran after scope cancellation")));
            assert!(matches!(scope.join_all(), Err(TaskError::Trapped(t)) if t.task_id == fail));
            assert_eq!(scope.with_frame(late, |frame| frame.cancelled), Some(true));
        } else {
            scope.join_all().expect("join");
        }
        let cancelled = poll != TaskPoll::Completed;
        assert_eq!(scope.with_frame(reader, |frame| frame.cancelled), Some(cancelled));
        let expected = if cancelled { vec![(3, 41), (1, 41)] } else { vec![] };
        assert_eq!(*observed.lock().expect("cleanup log"), expected);
    }
}

#[test]
fn hundred_thousand_parked_tasks_under_200mb() {
    const N: usize = 100_000;
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let ch: Arc<Chan<u64>> =
        Chan::with_runtime(N, "park", pool.ctx().waker(), None, None).expect("chan");
    let mut scope = pool.scope();
    let done = Arc::new(AtomicUsize::new(0));

    for i in 0..N {
        let ch = Arc::clone(&ch);
        let done = Arc::clone(&done);
        scope.spawn(
            16,
            move |frame| {
                frame
                    .write_u64(FrameRef::new(0, 0), i as u64)
                    .expect("write slot");
            },
            Box::new(move |frame| {
                match ch.poll_recv(frame.id) {
                    Ok(Some(val)) => {
                        let _ = frame.write_u64(FrameRef::new(1, 8), val);
                        done.fetch_add(1, Ordering::Relaxed);
                        TaskPoll::Completed
                    }
                    Ok(None) => TaskPoll::Pending,
                    Err(_) => TaskPoll::Cancelled,
                }
            }),
        );
    }

    // Drive every task once until all 100,000 are parked on the empty channel.
    for id in 1..=(N as u64) {
        let _ = pool.step_specific(TaskId(id));
    }
    assert_eq!(pool.parked_count(), N);
    let bytes = pool.approx_task_bytes();
    let mb = bytes as f64 / (1024.0 * 1024.0);
    eprintln!("100,000 parked tasks approx_task_bytes = {bytes} B ({mb:.2} MiB)");
    assert!(bytes < 200 * 1024 * 1024, "exceeded 200 MB ceiling: {mb:.2} MiB");

    // Closing wakes every parked task cleanly without leaking or hanging.
    ch.close(None);
    scope.join_all().expect("scope join after close");
    assert_eq!(done.load(Ordering::Relaxed), 0);
}

#[test]
fn par_for_reduce_bit_exact_f64_across_thread_counts() {
    const LEN: usize = 200_000;
    const LEAF: usize = 1024;
    let xs: Vec<f64> = (0..LEN)
        .map(|i| {
            let t = (i as f64) * 0.000_137 + 1e-7;
            t.sin() * 1e3 + (i as f64) * 1e-9 - (t * 0.3).cos() * 1e-4
        })
        .collect();
    let ys: Vec<f64> = (0..LEN)
        .map(|i| ((i as f64) * 0.001_91).cos() * 0.75 + 1e-11 * (i as f64))
        .collect();

    let mut ref_sum_bits = None;
    let mut ref_dot_bits = None;
    for threads in [1usize, 2, 4, 8, 16] {
        let sum = par_for_reduce(
            threads,
            LEN,
            LEAF,
            0.0f64,
            |r| xs[r].iter().copied().fold(0.0f64, |acc, v| acc + v),
            |a, b| a + b,
        );
        let dot = par_for_reduce(
            threads,
            LEN,
            LEAF,
            0.0f64,
            |r| {
                xs[r.clone()]
                    .iter()
                    .zip(&ys[r])
                    .fold(0.0f64, |acc, (&a, &b)| acc + a * b)
            },
            |a, b| a + b,
        );
        match (ref_sum_bits, ref_dot_bits) {
            (None, None) => {
                ref_sum_bits = Some(sum.to_bits());
                ref_dot_bits = Some(dot.to_bits());
            }
            (Some(sb), Some(db)) => {
                assert_eq!(sum.to_bits(), sb, "sum mismatch at threads={threads}");
                assert_eq!(dot.to_bits(), db, "dot mismatch at threads={threads}");
            }
            _ => unreachable!(),
        }
    }
    // Auto threads (0) and auto leaf (0) must match explicit 1, 2, 4 threads bit-for-bit,
    // including short loops (len = 4) that previously collapsed into a single leaf.
    for len in [4usize, 1000usize] {
        let mut expected = None;
        for threads in [0usize, 1, 2, 4] {
            let bits = par_for_reduce(
                threads,
                len,
                0,
                0.0f64,
                |r| r.fold(0.0f64, |acc, i| acc + 1.0f64 / (i as f64 + 1.0f64)),
                |a, b| a + b,
            )
            .to_bits();
            match expected {
                None => expected = Some(bits),
                Some(want) => assert_eq!(bits, want, "auto mismatch len={len} threads={threads}"),
            }
        }
    }
    // Also verify disarm_on_cancel suppresses handlers for normally consumed resources.
    let mut f = TaskFrame::new(TaskId(99), 0);
    let fired = Arc::new(AtomicUsize::new(0));
    let f1 = Arc::clone(&fired);
    let f2 = Arc::clone(&fired);
    f.register_on_cancel(10, "kept", Box::new(move |_| { f1.fetch_add(1, Ordering::Relaxed); }));
    f.register_on_cancel(20, "consumed", Box::new(move |_| { f2.fetch_add(1, Ordering::Relaxed); }));
    assert!(f.disarm_on_cancel(20));
    let seq = std::sync::atomic::AtomicU64::new(0);
    assert_eq!(f.run_on_cancel(None, &seq), 1);
    assert_eq!(fired.load(Ordering::Relaxed), 1);

    let out = Arc::new((0..128).map(|_| AtomicUsize::new(0)).collect::<Vec<_>>());
    let out_ref = Arc::clone(&out);
    par_for(4, 128, 16, move |i| {
        out_ref[i].store(i * 3 + 1, Ordering::Relaxed);
    });
    for (i, slot) in out.iter().enumerate() {
        assert_eq!(slot.load(Ordering::Relaxed), i * 3 + 1);
    }
}

#[test]
fn sibling_trap_cancels_parked_siblings_in_reverse_on_cancel_order() {
    let events = Arc::new(Mutex::new(Vec::<RuntimeEvent>::new()));
    let ev_hook = Arc::clone(&events);
    let hook: EventHook = Arc::new(move |ev| {
        if let Ok(mut log) = ev_hook.lock() {
            log.push(ev);
        }
    });
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, Some(hook));
    let ch: Arc<Chan<u32>> =
        Chan::with_runtime(1, "gate", pool.ctx().waker(), None, pool.ctx().hook()).expect("chan");
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));

    let mut scope = pool.scope();
    for tag in ["sib_a", "sib_b"] {
        let ch = Arc::clone(&ch);
        let o1 = Arc::clone(&order);
        let o2 = Arc::clone(&order);
        let o3 = Arc::clone(&order);
        scope.spawn(
            0,
            move |frame| {
                frame.register_on_cancel(1, "db_conn", Box::new(move |_| o1.lock().expect("m").push("db_conn")));
                frame.register_on_cancel(2, "file_fd", Box::new(move |_| o2.lock().expect("m").push("file_fd")));
                frame.register_on_cancel(3, "temp_buf", Box::new(move |_| o3.lock().expect("m").push("temp_buf")));
                let _ = tag;
            },
            Box::new(move |frame| {
                match ch.poll_recv(frame.id) {
                    Ok(Some(_)) => TaskPoll::Completed,
                    Ok(None) => TaskPoll::Pending,
                    Err(_) => TaskPoll::Cancelled,
                }
            }),
        );
    }

    // Give siblings a brief moment to park, then spawn the trapping task.
    std::thread::sleep(std::time::Duration::from_millis(10));
    scope.spawn(
        0,
        |_| {},
        Box::new(|_| TaskPoll::Trapped("boom".into())),
    );

    let err = scope.join_all().expect_err("scope must surface trap");
    assert!(matches!(err, TaskError::Trapped(ref t) if t.message == "boom"));
    let unwind = order.lock().expect("m").clone();
    assert_eq!(unwind.len(), 6, "both siblings must unwind 3 resources each: {unwind:?}");
    let evs = events.lock().expect("ev");
    let mut by_task: std::collections::BTreeMap<u64, Vec<&'static str>> =
        std::collections::BTreeMap::new();
    let mut seqs = std::collections::BTreeSet::new();
    for ev in evs.iter() {
        if let RuntimeEvent::Cancel(c) = ev {
            assert!(seqs.insert(c.seq), "duplicate cancel_seq {}", c.seq);
            by_task.entry(c.task_id.0).or_default().push(c.label);
        }
    }
    assert_eq!(seqs.len(), 6);
    assert_eq!(by_task.len(), 2);
    for labels in by_task.values() {
        assert_eq!(labels.as_slice(), &["temp_buf", "file_fd", "db_conn"]);
    }
}

#[test]
fn deadlock_cycle_detector_2_task_and_4_task_with_call_sites() {
    for n in [2usize, 4] {
        let pool = TaskPool::new(ScheduleMode::Deterministic, None);
        let ctx = pool.ctx();
        let locks: Vec<Arc<Lock<u32>>> = (0..n)
            .map(|i| Lock::new(0, format!("L{i}"), Some(ctx.waker()), Some(ctx.wait_graph()), None))
            .collect();
        let mut scope = pool.scope();
        let ready = Arc::new(AtomicUsize::new(0));
        for i in 0..n {
            let l_hold = Arc::clone(&locks[i]);
            let l_want = Arc::clone(&locks[(i + 1) % n]);
            let ready = Arc::clone(&ready);
            let hold_site = format!("worker_{i}::acquire_L{i}");
            let want_site = format!("worker_{i}::acquire_L{}", (i + 1) % n);
            scope.spawn(
                0,
                move |frame| {
                    frame.push_call_site(hold_site);
                    frame.push_call_site(want_site);
                },
                Box::new(move |frame| {
                    if frame.state_tag == 0 {
                        if !l_hold.poll_acquire(frame.id) {
                            return TaskPoll::Pending;
                        }
                        frame.state_tag = 1;
                        ready.fetch_add(1, Ordering::Relaxed);
                        return TaskPoll::Yielded;
                    }
                    if ready.load(Ordering::Relaxed) < n {
                        return TaskPoll::Yielded;
                    }
                    if !l_want.poll_acquire(frame.id) {
                        return TaskPoll::Pending;
                    }
                    let _ = l_want.release(frame.id);
                    let _ = l_hold.release(frame.id);
                    TaskPoll::Completed
                }),
            );
        }
        let err = scope.join_all().expect_err("must detect deadlock cycle");
        match err {
            TaskError::Deadlock(report) => {
                assert_eq!(report.cycle.len(), n, "wrong cycle len: {}", report.summary);
                for edge in &report.cycle {
                    assert!(!edge.task_call_sites.is_empty());
                    assert!(!edge.holder_call_sites.is_empty());
                }
            }
            other => panic!("expected Deadlock, got {other:?}"),
        }
    }
}

#[test]
fn multithread_chan_and_lock_stress_randomized() {
    for round in 0..500u64 {
        let threads = [1usize, 2, 4, 8][(round as usize) % 4];
        let pool = TaskPool::new(ScheduleMode::WorkStealing { threads }, None);
        let ctx = pool.ctx();
        let ch: Arc<Chan<u64>> =
            Chan::with_runtime(4, "pipe", ctx.waker(), None, None).expect("chan");
        let sum_lock: Arc<Lock<u64>> =
            Lock::new(0, "sum", Some(ctx.waker()), Some(ctx.wait_graph()), None);
        let total_items = 200u64;
        let producers = 4u64;
        let consumers = 4u64;
        let prod_done = Arc::new(AtomicUsize::new(0));
        let sent_count = Arc::new(AtomicUsize::new(0));
        let recv_done = Arc::new(AtomicBool::new(false));
        let mut scope = pool.scope();

        for p in 0..producers {
            let ch = Arc::clone(&ch);
            let prod_done = Arc::clone(&prod_done);
            let sent_count = Arc::clone(&sent_count);
            scope.spawn(
                16,
                move |f| {
                    f.write_u64(FrameRef::new(0, 0), p).expect("p");
                },
                Box::new(move |f| {
                    let mut idx = f.read_u64(FrameRef::new(0, 0)).expect("idx");
                    if f.state_tag == 1 {
                        match ch.take_send_result(f.id) {
                            Some(Ok(())) => {
                                f.state_tag = 0;
                                idx += producers;
                                f.write_u64(FrameRef::new(0, 0), idx).expect("w");
                                sent_count.fetch_add(1, Ordering::Relaxed);
                            }
                            Some(Err(_)) => return TaskPoll::Cancelled,
                            None => return TaskPoll::Pending,
                        }
                    }
                    if idx >= total_items {
                        if prod_done.fetch_add(1, Ordering::AcqRel) + 1 == producers as usize {
                            ch.close(Some(f.id));
                        }
                        return TaskPoll::Completed;
                    }
                    let v = idx + 1;
                    match ch.poll_send(f.id, v) {
                        Ok(true) => {
                            f.write_u64(FrameRef::new(0, 0), idx + producers).expect("w");
                            sent_count.fetch_add(1, Ordering::Relaxed);
                            TaskPoll::Yielded
                        }
                        Ok(false) => {
                            f.state_tag = 1;
                            TaskPoll::Pending
                        }
                        Err(_) => TaskPoll::Cancelled,
                    }
                }),
            );
        }

        for _ in 0..consumers {
            let ch = Arc::clone(&ch);
            let sum_lock = Arc::clone(&sum_lock);
            let recv_done = Arc::clone(&recv_done);
            scope.spawn(
                16,
                |_| {},
                Box::new(move |f| {
                    if f.state_tag == 0 {
                        match ch.poll_recv(f.id) {
                            Ok(Some(val)) => {
                                f.write_u64(FrameRef::new(0, 0), val).expect("w");
                                f.state_tag = 1;
                            }
                            Ok(None) => return TaskPoll::Pending,
                            Err(TaskError::ChannelClosed) => {
                                recv_done.store(true, Ordering::Relaxed);
                                return TaskPoll::Completed;
                            }
                            Err(_) => return TaskPoll::Cancelled,
                        }
                    }
                    if !sum_lock.poll_acquire(f.id) {
                        return TaskPoll::Pending;
                    }
                    let val = f.read_u64(FrameRef::new(0, 0)).expect("val");
                    sum_lock
                        .with_owner(f.id, |acc| *acc += val)
                        .expect("owner");
                    sum_lock.release(f.id).expect("release");
                    f.state_tag = 0;
                    TaskPoll::Yielded
                }),
            );
        }

        scope.join_all().expect("stress join");
        assert_eq!(sent_count.load(Ordering::Relaxed), total_items as usize);
        let expected = total_items * (total_items + 1) / 2;
        assert_eq!(sum_lock.inspect(|&v| v), expected, "round {round}");
    }
}

#[test]
fn cancelled_lock_waiter_does_not_strand_later_tickets() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let ctx = pool.ctx();
    let lk = Lock::new(0u32, "mtx", Some(ctx.waker()), Some(ctx.wait_graph()), None);
    let holder_scope = pool.scope();
    let mut cancel_scope = pool.scope();
    let mut waiter_scope = pool.scope();

    let t_hold = holder_scope.spawn(
        0,
        |_| {},
        {
            let lk = Arc::clone(&lk);
            Box::new(move |f| {
                if f.state_tag == 0 {
                    assert!(lk.poll_acquire(f.id));
                    f.state_tag = 1;
                    return TaskPoll::Pending;
                }
                lk.release(f.id).expect("release");
                TaskPoll::Completed
            })
        },
    );
    let t_cancel = cancel_scope.spawn(
        0,
        |_| {},
        {
            let lk = Arc::clone(&lk);
            Box::new(move |f| {
                if lk.poll_acquire(f.id) {
                    let _ = lk.release(f.id);
                    TaskPoll::Completed
                } else {
                    TaskPoll::Pending
                }
            })
        },
    );
    let got_lock = Arc::new(AtomicBool::new(false));
    let t_wait = waiter_scope.spawn(
        0,
        |_| {},
        {
            let lk = Arc::clone(&lk);
            let got_lock = Arc::clone(&got_lock);
            Box::new(move |f| {
                if lk.poll_acquire(f.id) {
                    got_lock.store(true, Ordering::Release);
                    lk.release(f.id).expect("release");
                    TaskPoll::Completed
                } else {
                    TaskPoll::Pending
                }
            })
        },
    );

    assert!(pool.step_specific(t_hold)); // acquires lock and parks
    assert!(pool.step_specific(t_cancel)); // waiter[0]
    assert!(pool.step_specific(t_wait)); // waiter[1]
    cancel_scope.cancel_all();
    cancel_scope.join_all().expect("cancel scope joins");
    ctx.waker()(t_hold);
    assert!(pool.step_specific(t_hold)); // releases lock; must wake waiter[1]
    waiter_scope.join_all().expect("waiter scope joins");
    let mut holder_scope = holder_scope;
    holder_scope.join_all().expect("holder scope joins");
    assert!(got_lock.load(Ordering::Acquire));
}

#[test]
fn finished_frames_live_only_as_long_as_the_scope() {
    for mode in [ScheduleMode::Deterministic, ScheduleMode::WorkStealing { threads: 2 }] {
        let pool = TaskPool::new(mode, None);
        for _ in 0..100 {
            let mut scope = pool.scope();
            let id = scope.spawn(4096, |_| {}, Box::new(|_| TaskPoll::Completed));
            scope.join_all().expect("completed");
            assert!(scope.with_frame(id, |_| ()).is_some());
            assert!(pool.approx_task_bytes() >= 4096);
            drop(scope);
            assert_eq!(pool.approx_task_bytes(), 0);
        }
    }
}

#[test]
fn final_pool_owner_can_be_released_by_its_worker() {
    for threads in [1, 4] {
        let pool = Arc::new(TaskPool::new(ScheduleMode::WorkStealing { threads }, None));
        let mut scope = pool.scope();
        let mut owner = Some(pool);
        let (tx, rx) = std::sync::mpsc::channel();
        scope.spawn(0, |_| {}, Box::new(move |_| {
            let pool = owner.take().expect("only one poll");
            // Report a self-join panic to the test without leaving an unfinished scope.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(pool)));
            tx.send(outcome.is_ok()).expect("test receiver");
            TaskPoll::Completed
        }));
        scope.join_all().expect("last worker finished");
        assert!(rx.recv().expect("pool release"), "worker joined itself");
    }
}
