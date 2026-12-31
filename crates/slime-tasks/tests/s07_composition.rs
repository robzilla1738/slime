//! S07 comprehensive structured task composition tests (`crates/slime-tasks`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slime_tasks::*;

#[test]
fn cancellation_tree_propagates_and_unwinds_lifo() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None);
    let root = pool.scope();
    let child = root.child_scope();
    let grandchild = child.child_scope();
    let great = grandchild.child_scope();

    let log = Arc::new(Mutex::new(Vec::new()));
    let parked = Arc::new(AtomicUsize::new(0));
    let scopes = [&root, &child, &grandchild, &great];
    for (depth, sc) in scopes.iter().enumerate() {
        let log_c = Arc::clone(&log);
        let parked_c = Arc::clone(&parked);
        sc.spawn(
            0,
            move |frame| {
                let l1 = Arc::clone(&log_c);
                frame.register_on_cancel(1, "first", Box::new(move |_| l1.lock().expect("log lock").push((depth, 1))));
                let l2 = Arc::clone(&log_c);
                frame.register_on_cancel(2, "second", Box::new(move |_| l2.lock().expect("log lock").push((depth, 2))));
            },
            Box::new(move |frame| {
                if frame.cancelled {
                    return TaskPoll::Cancelled;
                }
                parked_c.fetch_add(1, Ordering::AcqRel);
                TaskPoll::Pending
            }),
        );
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    while parked.load(Ordering::Acquire) < 4 && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(parked.load(Ordering::Acquire), 4);

    // Inspect tree before cancel.
    assert_eq!(root.snapshot().child_scopes, vec![child.id()]);
    assert_eq!(child.snapshot().parent_id, Some(root.id()));
    assert_eq!(pool.inspect_scopes().len(), 4);
    assert_eq!(pool.inspect_tasks().len(), 4);

    root.cancel_all();
    assert!(root.is_cancelled());
    assert!(child.is_cancelled());
    assert!(grandchild.is_cancelled());
    assert!(great.is_cancelled());

    // A child scope created after ancestor cancel starts cancelled immediately.
    let late = great.child_scope();
    assert!(late.is_cancelled());
    drop(late);

    drop(great);
    drop(grandchild);
    drop(child);
    drop(root);

    let entries = log.lock().expect("log lock").clone();
    assert_eq!(entries.len(), 8);
    // Every depth unwinds slot 2 before slot 1 (LIFO).
    for depth in 0..4 {
        let pos2 = entries.iter().position(|&x| x == (depth, 2)).expect("slot 2 entry");
        let pos1 = entries.iter().position(|&x| x == (depth, 1)).expect("slot 1 entry");
        assert!(pos2 < pos1, "depth {depth} did not unwind LIFO: {entries:?}");
    }
    assert_eq!(pool.stats().live, 0);
    assert_eq!(pool.stats().parked, 0);
    assert!(pool.inspect_scopes().is_empty());
}

#[test]
fn deep_cancellation_tree_iterative_no_overflow() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let mut chain = vec![pool.scope()];
    for _ in 0..200 {
        let next = chain.last().expect("parent scope").child_scope();
        chain.push(next);
    }
    let deepest = chain.last().expect("deepest scope");
    let cleaned = Arc::new(AtomicBool::new(false));
    let c = Arc::clone(&cleaned);
    deepest.spawn(
        0,
        move |frame| {
            frame.register_on_cancel(1, "deep", Box::new(move |_| c.store(true, Ordering::Release)));
        },
        Box::new(|frame| if frame.cancelled { TaskPoll::Cancelled } else { TaskPoll::Pending }),
    );
    chain[0].cancel_all();
    assert!(chain.last().expect("deepest scope").is_cancelled());
    while let Some(mut s) = chain.pop() {
        s.join_all().expect("cancelled join ok");
    }
    assert!(cleaned.load(Ordering::Acquire));
    assert_eq!(pool.stats().live, 0);
}

#[test]
fn scoped_results_collect_values_and_propagate_cancel_and_trap() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None);
    let mut scope = pool.scope();
    let handles: Vec<ScopedHandle<u64>> = (0..16u64)
        .map(|i| spawn_result(&scope, move |_| Ok(i * i + 1)))
        .collect();
    let results = join_results(&mut scope, handles).expect("join ok");
    let values: Vec<u64> = results.into_iter().map(|r| r.expect("item ok")).collect();
    let expected: Vec<u64> = (0..16u64).map(|i| i * i + 1).collect();
    assert_eq!(values, expected);
    drop(scope);

    // Trap cancels sibling and reports Trapped.
    let mut s2 = pool.scope();
    let h_good = spawn_result(&s2, |_| Err::<u64, _>(TaskError::Cancelled));
    let h_bad = spawn_result(&s2, |_| {
        Err::<u64, _>(TaskError::InvalidConfig("boom"))
    });
    let err = join_results(&mut s2, vec![h_good, h_bad]).expect_err("must propagate trap");
    assert!(matches!(err, TaskError::Trapped(_)), "got {err:?}");
    assert_eq!(pool.stats().live, 0);
}

#[test]
fn race_cancels_losers_runs_cleanup_and_handles_deadlines() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None);
    let loser_cleaned = Arc::new(AtomicUsize::new(0));
    let mut branches = Vec::new();
    for i in 0..4usize {
        let cleaned = Arc::clone(&loser_cleaned);
        if i == 2 {
            branches.push(RaceBranch::new(move |_| RacePoll::Ready(42u64)));
        } else {
            branches.push(RaceBranch::with_setup(
                0,
                move |frame| {
                    frame.register_on_cancel(
                        1,
                        "loser",
                        Box::new(move |_| {
                            cleaned.fetch_add(1, Ordering::AcqRel);
                        }),
                    );
                },
                |frame| {
                    if frame.cancelled {
                        RacePoll::Cancelled
                    } else {
                        RacePoll::Pending
                    }
                },
            ));
        }
    }
    let (idx, val) = race_tasks(&pool, Some(monotonic_now_ns() + 2_000_000_000), branches)
        .expect("race winner");
    assert_eq!((idx, val), (2, 42));
    assert_eq!(loser_cleaned.load(Ordering::Acquire), 3);
    assert_eq!(pool.stats().live, 0);

    // Deadline expiry cancels every branch and returns TimedOut.
    let timeout_cleaned = Arc::new(AtomicUsize::new(0));
    let tc1 = Arc::clone(&timeout_cleaned);
    let tc2 = Arc::clone(&timeout_cleaned);
    let err = race_tasks::<u64>(
        &pool,
        Some(monotonic_now_ns() + 25_000_000),
        vec![
            RaceBranch::with_setup(
                0,
                move |f| f.register_on_cancel(1, "t1", Box::new(move |_| { tc1.fetch_add(1, Ordering::AcqRel); })),
                |f| if f.cancelled { RacePoll::Cancelled } else { RacePoll::Pending },
            ),
            RaceBranch::with_setup(
                0,
                move |f| f.register_on_cancel(1, "t2", Box::new(move |_| { tc2.fetch_add(1, Ordering::AcqRel); })),
                |f| if f.cancelled { RacePoll::Cancelled } else { RacePoll::Pending },
            ),
        ],
    )
    .expect_err("must time out");
    assert_eq!(err, TaskError::TimedOut);
    assert_eq!(timeout_cleaned.load(Ordering::Acquire), 2);
    assert_eq!(pool.stats().live, 0);

    // Virtual deadline in Deterministic mode.
    let dpool = TaskPool::new(ScheduleMode::Deterministic, None);
    let dscope = dpool.scope();
    let dclean = Arc::new(AtomicBool::new(false));
    let dc = Arc::clone(&dclean);
    let res = run_with_deadline(&dscope, 100, |child| {
        child.spawn(
            0,
            move |f| f.register_on_cancel(1, "vt", Box::new(move |_| dc.store(true, Ordering::Release))),
            Box::new(|f| if f.cancelled { TaskPoll::Cancelled } else { TaskPoll::Pending }),
        );
        dpool.fire_expired_timers(100);
        Ok(())
    });
    assert_eq!(res, Err(TaskError::TimedOut));
    assert!(dclean.load(Ordering::Acquire));
}

#[test]
fn select_handles_ready_wait_rendezvous_close_cancel_and_timeout() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 2 }, None);
    let c0: Arc<Chan<u64>> = Chan::new(2, "c0").expect("chan c0");
    let c1: Arc<Chan<u64>> = Chan::new(2, "c1").expect("chan c1");

    // Round-robin fairness: two consecutive calls with both ready serve both channels.
    assert!(matches!(c0.try_send_owned(10), SendOwnedResult::Ok));
    assert!(matches!(c1.try_send_owned(20), SendOwnedResult::Ok));
    let first = select_recv(&[Arc::clone(&c0), Arc::clone(&c1)], None, None);
    let second = select_recv(&[Arc::clone(&c0), Arc::clone(&c1)], None, None);
    assert!(
        matches!(
            (first, second),
            (SelectOutcome::Ready(0, 10), SelectOutcome::Ready(1, 20))
                | (SelectOutcome::Ready(1, 20), SelectOutcome::Ready(0, 10))
        ),
        "expected both channels served fairly"
    );

    // Closed channel is skipped while sibling stays open.
    c0.close(None);
    let c1_send = Arc::clone(&c1);
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(15));
        let _ = c1_send.try_send_owned(99);
    });
    assert_eq!(select_recv(&[Arc::clone(&c0), Arc::clone(&c1)], Some(monotonic_now_ns() + 2_000_000_000), None), SelectOutcome::Ready(1, 99));
    h.join().expect("sender thread");

    // All closed returns AllClosed.
    c1.close(None);
    assert_eq!(select_recv(&[Arc::clone(&c0), Arc::clone(&c1)], None, None), SelectOutcome::AllClosed);

    // Timeout and cancel token.
    let c2: Arc<Chan<u64>> = Chan::new(1, "c2").expect("chan c2");
    assert_eq!(
        select_recv(&[Arc::clone(&c2)], Some(monotonic_now_ns() + 20_000_000), None),
        SelectOutcome::TimedOut
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_t = Arc::clone(&cancel);
    let ch_wake = Arc::clone(&c2);
    let ht = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(15));
        cancel_t.store(true, Ordering::Release);
        ch_wake.close(None);
    });
    let out = select_recv(&[Arc::clone(&c2)], Some(monotonic_now_ns() + 2_000_000_000), Some(&cancel));
    ht.join().expect("cancel thread");
    assert!(matches!(out, SelectOutcome::Cancelled | SelectOutcome::AllClosed));

    // Rendezvous sender arriving mid-wait wakes select_recv immediately.
    let rdv: Arc<Chan<u64>> =
        Chan::rendezvous_with_runtime("rdv", pool.wake_callback(), Some(pool.ctx().wait_graph()), None, None);
    let rdv_s = Arc::clone(&rdv);
    let mut sscope = pool.scope();
    sscope.spawn(
        0,
        |_| {},
        Box::new(move |f| match f.state_tag {
            0 => {
                match rdv_s.poll_send_wait(f.id, 777, None, 0, f.cancelled) {
                    SendWaitState::Ok => TaskPoll::Completed,
                    SendWaitState::Pending => {
                        f.state_tag = 1;
                        TaskPoll::Pending
                    }
                    _ => TaskPoll::Cancelled,
                }
            }
            _ => TaskPoll::Completed,
        }),
    );
    let got = select_recv(&[Arc::clone(&rdv)], Some(monotonic_now_ns() + 2_000_000_000), None);
    sscope.join_all().expect("rdv sender done");
    assert_eq!(got, SelectOutcome::Ready(0, 777));

    // Heterogeneous SelectSet across Chan<u64> and Chan<String>.
    let ci: Arc<Chan<u64>> = Chan::new(1, "ci").expect("chan ci");
    let cs: Arc<Chan<String>> = Chan::new(1, "cs").expect("chan cs");
    let _ = cs.try_send_owned("hello".into());
    let mut got_i = None;
    let mut got_s = None;
    let sr = SelectSet::new()
        .on_recv(&ci, |v| got_i = Some(v))
        .on_recv(&cs, |s| got_s = Some(s))
        .wait(Some(monotonic_now_ns() + 1_000_000_000), None);
    assert_eq!(sr, SelectResult::Ready(1));
    assert_eq!(got_i, None);
    assert_eq!(got_s.as_deref(), Some("hello"));
}

#[test]
fn bounded_crawler_streaming_build_graph_and_actor() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None);

    // 1. Bounded crawler against local cyclic graph fixture.
    let graph: BTreeMap<usize, Vec<usize>> = BTreeMap::from([
        (0, vec![1, 2]),
        (1, vec![2, 3]),
        (2, vec![0, 4]),
        (3, vec![4, 5]),
        (4, vec![5, 1]),
        (5, vec![]),
    ]);
    let visited = Arc::new(Mutex::new(BTreeSet::from([0usize])));
    let mut frontier = vec![0usize];
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let scope = pool.scope();
    while !frontier.is_empty() {
        let g = graph.clone();
        let a = Arc::clone(&active);
        let p = Arc::clone(&peak);
        let batches = par_map_scoped(&scope, 2, Some(monotonic_now_ns() + 2_000_000_000), frontier, move |_, node, _| {
            let cur = a.fetch_add(1, Ordering::AcqRel) + 1;
            p.fetch_max(cur, Ordering::AcqRel);
            let out = g.get(&node).cloned().unwrap_or_default();
            a.fetch_sub(1, Ordering::AcqRel);
            Ok(out)
        })
        .expect("crawler wave ok");
        let mut next = Vec::new();
        let mut vis = visited.lock().expect("visited lock");
        for edges in batches {
            for target in edges {
                if vis.insert(target) {
                    next.push(target);
                }
            }
        }
        frontier = next;
    }
    assert_eq!(visited.lock().expect("visited lock").len(), 6);
    assert!(peak.load(Ordering::Acquire) <= 2, "exceeded max_in_flight=2");
    drop(scope);

    // 2. Streaming build graph pipeline: source -> compile -> link -> artifact sink.
    let mut pscope = pool.scope();
    let ch_src = Chan::with_runtime(2, "src", pool.wake_callback(), Some(pool.ctx().wait_graph()), None).expect("ch_src");
    let ch_obj = Chan::with_runtime(2, "obj", pool.wake_callback(), Some(pool.ctx().wait_graph()), None).expect("ch_obj");
    let ch_bin = Chan::with_runtime(2, "bin", pool.wake_callback(), Some(pool.ctx().wait_graph()), None).expect("ch_bin");
    let mut idx = 0u64;
    spawn_producer(&pscope, Arc::clone(&ch_src), move |_| {
        if idx < 100 {
            idx += 1;
            Some(idx)
        } else {
            None
        }
    });
    pipe_stage(&pscope, Arc::clone(&ch_src), Arc::clone(&ch_obj), |unit| Ok(unit * 3));
    pipe_stage(&pscope, Arc::clone(&ch_obj), Arc::clone(&ch_bin), |obj| Ok(obj + 7));
    let mut collected = Vec::new();
    loop {
        match select_recv(&[Arc::clone(&ch_bin)], Some(monotonic_now_ns() + 2_000_000_000), None) {
            SelectOutcome::Ready(0, v) => collected.push(v),
            SelectOutcome::AllClosed => break,
            other => panic!("unexpected build graph outcome: {other:?}"),
        }
    }
    pscope.join_all().expect("build graph clean shutdown");
    let expected: Vec<u64> = (1..=100u64).map(|u| u * 3 + 7).collect();
    assert_eq!(collected, expected);
    drop(pscope);

    // 3. Structured actor with bounded mailbox backpressure, FIFO order, and once-only on_stop.
    let mut ascope = pool.scope();
    let stopped = Arc::new(Mutex::new(None));
    let stopped_c = Arc::clone(&stopped);
    let actor = spawn_actor(
        &ascope,
        2,
        Vec::<u64>::new(),
        |state, msg| {
            state.push(msg);
            Ok(())
        },
        move |final_state| {
            *stopped_c.lock().expect("stopped lock") = Some(final_state);
        },
    )
    .expect("spawn actor");
    for i in 1..=20u64 {
        let mut msg = i;
        loop {
            match actor.try_send(msg) {
                SendOwnedResult::Ok => break,
                SendOwnedResult::Full(back) => {
                    msg = back;
                    std::thread::yield_now();
                }
                SendOwnedResult::Closed(_) => panic!("actor closed early"),
            }
        }
    }
    actor.close();
    ascope.join_all().expect("actor clean drain");
    assert_eq!(stopped.lock().expect("stopped lock").clone(), Some((1..=20u64).collect()));
    assert_eq!(pool.stats().live, 0);
}

#[test]
fn par_for_disjoint_and_par_map_match_serial() {
    let mut data: Vec<u64> = (0..4099u64).collect();
    let mut serial = data.clone();
    for (i, v) in serial.iter_mut().enumerate() {
        *v = (*v).wrapping_mul(2654435761) ^ (i as u64);
    }
    for threads in [1usize, 2, 4, 8] {
        let mut got = data.clone();
        par_for_disjoint(threads, &mut got, 128, |start, chunk| {
            for (off, v) in chunk.iter_mut().enumerate() {
                *v = (*v).wrapping_mul(2654435761) ^ ((start + off) as u64);
            }
        });
        assert_eq!(got, serial, "par_for_disjoint mismatch on threads={threads}");

        let mapped = par_map(threads, &data, 128, |i, &x| x.wrapping_mul(2654435761) ^ (i as u64));
        assert_eq!(mapped, serial, "par_map mismatch on threads={threads}");

        let mapped_auto = par_map(threads, &data, 0, |i, &x| x.wrapping_mul(2654435761) ^ (i as u64));
        assert_eq!(mapped_auto, serial, "par_map(auto) mismatch on threads={threads}");
    }
    for n in [1usize, 2, 3, 5, 7, 17] {
        let small: Vec<u64> = (0..n as u64).collect();
        let want: Vec<u64> = small.iter().enumerate().map(|(i, &x)| x * 11 + i as u64).collect();
        assert_eq!(par_map(4, &small, 0, |i, &x| x * 11 + i as u64), want);
    }
    data.clear();
    par_for_disjoint(4, &mut data, 0, |_, _| panic!("must not run"));
    assert!(par_map(4, &data, 0, |_, &x| x).is_empty());
}

#[test]
fn round2_regressions_parallel_auto_deadlines_cancel_drops_and_fair_select() {
    // 1. `par_map(0, &items, 0, f)` auto-detects hw threads instead of clamping 0 -> 1.
    let avail = std::thread::available_parallelism().map_or(1, usize::from);
    if avail >= 2 {
        let items: Vec<u64> = (0..4096u64).collect();
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let first = AtomicBool::new(true);
        let out = par_map(0, &items, 0, |_, &v| {
            let cur = active.fetch_add(1, Ordering::AcqRel) + 1;
            peak.fetch_max(cur, Ordering::AcqRel);
            // A short chunk may finish before another worker is scheduled.
            // Hold the first callback open until a distinct worker enters.
            if first.swap(false, Ordering::AcqRel) {
                let start = Instant::now();
                while peak.load(Ordering::Acquire) < 2 {
                    assert!(start.elapsed() < Duration::from_secs(5), "no concurrent par_map worker");
                    std::thread::yield_now();
                }
            }
            let mut x = v;
            for _ in 0..256 {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
            }
            active.fetch_sub(1, Ordering::AcqRel);
            x
        });
        assert_eq!(out.len(), items.len());
        assert!(peak.load(Ordering::Acquire) >= 2, "par_map(0,..,0,..) ran single-threaded (peak={})", peak.load(Ordering::Acquire));
    }

    // 2. `run_with_deadline` cancels descendants immediately and preserves body error over timeout.
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None);
    let root = pool.scope();
    let cleaned = Arc::new(AtomicBool::new(false));
    let cl = Arc::clone(&cleaned);
    let start = Instant::now();
    let res = run_with_deadline(&root, monotonic_now_ns() + 5_000_000_000, move |sc| {
        sc.spawn(
            0,
            move |f| f.register_on_cancel(1, "child", Box::new(move |_| cl.store(true, Ordering::Release))),
            Box::new(|f| if f.cancelled { TaskPoll::Cancelled } else { TaskPoll::Pending }),
        );
        std::thread::sleep(Duration::from_millis(20));
        Err::<(), _>(TaskError::InvalidConfig("body failed"))
    });
    assert!(start.elapsed() < Duration::from_secs(2), "run_with_deadline waited for deadline");
    assert_eq!(res, Err(TaskError::InvalidConfig("body failed")));
    assert!(cleaned.load(Ordering::Acquire));
    assert_eq!(pool.stats().live, 0);

    // 3. `spawn_producer` and `pipe_stage` drop parked payloads on cancel while channels remain alive.
    struct DropCounter {
        drops: Arc<AtomicUsize>,
    }
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::AcqRel);
        }
    }
    let prod_produced = Arc::new(AtomicUsize::new(0));
    let prod_dropped = Arc::new(AtomicUsize::new(0));
    let out_live = Chan::with_runtime(1, "out_live", pool.wake_callback(), Some(pool.ctx().wait_graph()), None).expect("out_live");
    let mut ps = pool.scope();
    let pp = Arc::clone(&prod_produced);
    let pd = Arc::clone(&prod_dropped);
    spawn_producer(&ps, Arc::clone(&out_live), move |_| {
        let idx = pp.fetch_add(1, Ordering::AcqRel);
        if idx < 2 { Some(DropCounter { drops: Arc::clone(&pd) }) } else { None }
    });
    let dl = Instant::now() + Duration::from_secs(2);
    while prod_produced.load(Ordering::Acquire) < 2 && Instant::now() < dl {
        std::thread::yield_now();
    }
    std::thread::sleep(Duration::from_millis(15));
    ps.cancel_all();
    let _ = ps.join_all();
    while let RecvState::Item(_) = out_live.recv_state() {}
    assert_eq!(prod_produced.load(Ordering::Acquire), prod_dropped.load(Ordering::Acquire), "spawn_producer leaked parked item");

    let in_pipe = Chan::with_runtime(2, "in_pipe", pool.wake_callback(), Some(pool.ctx().wait_graph()), None).expect("in_pipe");
    let out_pipe = Chan::with_runtime(1, "out_pipe", pool.wake_callback(), Some(pool.ctx().wait_graph()), None).expect("out_pipe");
    let st_tx = Arc::new(AtomicUsize::new(0));
    let st_drop = Arc::new(AtomicUsize::new(0));
    assert!(matches!(in_pipe.try_send_owned(1u64), SendOwnedResult::Ok));
    assert!(matches!(in_pipe.try_send_owned(2u64), SendOwnedResult::Ok));
    let mut pss = pool.scope();
    let tx_c = Arc::clone(&st_tx);
    let dr_c = Arc::clone(&st_drop);
    pipe_stage(&pss, Arc::clone(&in_pipe), Arc::clone(&out_pipe), move |_| {
        tx_c.fetch_add(1, Ordering::AcqRel);
        Ok(DropCounter { drops: Arc::clone(&dr_c) })
    });
    let dl = Instant::now() + Duration::from_secs(2);
    while st_tx.load(Ordering::Acquire) < 2 && Instant::now() < dl {
        std::thread::yield_now();
    }
    std::thread::sleep(Duration::from_millis(15));
    pss.cancel_all();
    let _ = pss.join_all();
    while let RecvState::Item(_) = out_pipe.recv_state() {}
    assert_eq!(st_tx.load(Ordering::Acquire), st_drop.load(Ordering::Acquire), "pipe_stage leaked parked output item");

    let rdv_in: Arc<Chan<DropCounter>> = Chan::rendezvous_with_runtime("rdv_in", pool.wake_callback(), Some(pool.ctx().wait_graph()), None, None);
    let rdv_out: Arc<Chan<DropCounter>> = Chan::with_runtime(1, "rdv_out", pool.wake_callback(), Some(pool.ctx().wait_graph()), None).expect("rdv_out");
    let rdv_drop = Arc::new(AtomicUsize::new(0));
    let mut rs = pool.scope();
    pipe_stage(&rs, Arc::clone(&rdv_in), Arc::clone(&rdv_out), Ok);
    std::thread::sleep(Duration::from_millis(10));
    let _ = rdv_in.poll_send_wait(TaskId(999_001), DropCounter { drops: Arc::clone(&rdv_drop) }, None, 0, false);
    rs.cancel_all();
    let _ = rs.join_all();
    drop(rdv_in.cancel_send_waiter(TaskId(999_001)));
    drop(rdv_in.take_send_wait_outcome(TaskId(999_001)));
    while let RecvState::Item(_) = rdv_out.recv_state() {}
    assert_eq!(rdv_drop.load(Ordering::Acquire), 1, "pipe_stage leaked rendezvous input item");

    // 4. `par_map_scoped` stops spawning/running remaining items on `Err(TaskError::Cancelled)`.
    let ran = Arc::new(AtomicUsize::new(0));
    let ran_c = Arc::clone(&ran);
    let map_res = par_map_scoped(&root, 1, Some(monotonic_now_ns() + 2_000_000_000), (0..20usize).collect(), move |idx, _, _| {
        ran_c.fetch_add(1, Ordering::AcqRel);
        if idx == 0 { Err(TaskError::Cancelled) } else { Ok(idx) }
    });
    assert_eq!(map_res, Err(TaskError::Cancelled));
    assert!(ran.load(Ordering::Acquire) < 20, "par_map_scoped ran all 20 items after Cancelled");

    // 5. `select_recv` and `SelectSet::wait` serve both ready channels fairly (no starvation).
    let fc0: Arc<Chan<u64>> = Chan::new(128, "fc0").expect("fc0");
    let fc1: Arc<Chan<u64>> = Chan::new(128, "fc1").expect("fc1");
    for i in 0..100u64 {
        assert!(matches!(fc0.try_send_owned(i), SendOwnedResult::Ok));
        assert!(matches!(fc1.try_send_owned(i), SendOwnedResult::Ok));
    }
    let (mut h0, mut h1) = (0usize, 0usize);
    for _ in 0..100 {
        match select_recv(&[Arc::clone(&fc0), Arc::clone(&fc1)], None, None) {
            SelectOutcome::Ready(0, _) => h0 += 1,
            SelectOutcome::Ready(1, _) => h1 += 1,
            other => panic!("unexpected select outcome: {other:?}"),
        }
    }
    assert!(h0 > 0 && h1 > 0, "select_recv starved a ready channel: h0={h0} h1={h1}");

    let sc0: Arc<Chan<u64>> = Chan::new(64, "sc0").expect("sc0");
    let sc1: Arc<Chan<u64>> = Chan::new(64, "sc1").expect("sc1");
    for i in 0..50u64 {
        assert!(matches!(sc0.try_send_owned(i), SendOwnedResult::Ok));
        assert!(matches!(sc1.try_send_owned(i), SendOwnedResult::Ok));
    }
    let (mut s0, mut s1) = (0usize, 0usize);
    for _ in 0..50 {
        match SelectSet::new().on_recv(&sc0, |_| {}).on_recv(&sc1, |_| {}).wait(None, None) {
            SelectResult::Ready(0) => s0 += 1,
            SelectResult::Ready(1) => s1 += 1,
            other => panic!("unexpected SelectSet outcome: {other:?}"),
        }
    }
    assert!(s0 > 0 && s1 > 0, "SelectSet starved a ready channel: s0={s0} s1={s1}");
    drop(root);
    assert_eq!(pool.stats().live, 0);
}
