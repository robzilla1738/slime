//! Stress tests for v0.0.7 safe channels, rendezvous handoff, deadlines, and worker capacity.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use slime_tasks::{
    monotonic_now_ns, Chan, RecvState, RecvWaitState, ScheduleMode, SendOwnedResult,
    SendWaitOutcome, SendWaitState, TaskPool, TaskPoll,
};

#[derive(Debug)]
struct OwnedMsg {
    producer: usize,
    seq: u32,
    id: u32,
    drops: Arc<AtomicUsize>,
}

impl Drop for OwnedMsg {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
    }
}

fn current_rss_bytes() -> Option<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    let kb: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    Some(kb * 1024)
}

#[test]
fn recv_state_drains_buffered_items_before_closed_and_try_send_returns_ownership() {
    let drops = Arc::new(AtomicUsize::new(0));
    let ch: Arc<Chan<OwnedMsg>> = Chan::new(2, "drain").expect("bounded");
    assert!(matches!(ch.recv_state(), RecvState::Empty));
    assert!(matches!(
        ch.try_send_owned(OwnedMsg { producer: 0, seq: 1, id: 1, drops: Arc::clone(&drops) }),
        SendOwnedResult::Ok
    ));
    assert!(matches!(
        ch.try_send_owned(OwnedMsg { producer: 0, seq: 2, id: 2, drops: Arc::clone(&drops) }),
        SendOwnedResult::Ok
    ));
    match ch.try_send_owned(OwnedMsg { producer: 0, seq: 3, id: 3, drops: Arc::clone(&drops) }) {
        SendOwnedResult::Full(msg) => {
            assert_eq!(msg.id, 3);
            assert_eq!(drops.load(Ordering::Relaxed), 0);
            drop(msg);
            assert_eq!(drops.load(Ordering::Relaxed), 1);
        }
        other => panic!("expected Full(3), got {}", matches!(other, SendOwnedResult::Ok)),
    }
    ch.close(None);
    match ch.try_send_owned(OwnedMsg { producer: 0, seq: 4, id: 4, drops: Arc::clone(&drops) }) {
        SendOwnedResult::Closed(msg) => {
            assert_eq!(msg.id, 4);
            drop(msg);
            assert_eq!(drops.load(Ordering::Relaxed), 2);
        }
        _ => panic!("expected Closed(4)"),
    }
    match ch.recv_state() {
        RecvState::Item(m) => {
            assert_eq!(m.id, 1);
            drop(m);
        }
        _ => panic!("expected Item(1)"),
    }
    match ch.recv_state() {
        RecvState::Item(m) => {
            assert_eq!(m.id, 2);
            drop(m);
        }
        _ => panic!("expected Item(2)"),
    }
    assert!(matches!(ch.recv_state(), RecvState::Closed));
    assert_eq!(drops.load(Ordering::Relaxed), 4);
}

#[test]
fn cap1_64_producers_64_consumers_100k_owned_messages_bounded_and_exact() {
    const PRODUCERS: usize = 64;
    const CONSUMERS: usize = 64;
    const TOTAL: usize = 100_000;

    let drops = Arc::new(AtomicUsize::new(0));
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None);
    let ctx = pool.ctx();
    let ch = Arc::new(Chan::with_runtime_and_timers(
        1,
        "stress_cap1",
        ctx.waker(),
        Some(ctx.wait_graph()),
        None,
        ctx.timer_hooks(),
    ));
    let remaining_producers = Arc::new(AtomicUsize::new(PRODUCERS));
    let received_bits = Arc::new((0..TOTAL).map(|_| AtomicBool::new(false)).collect::<Vec<_>>());
    let dup_count = Arc::new(AtomicUsize::new(0));
    let recv_count = Arc::new(AtomicUsize::new(0));
    let last_seq = Arc::new((0..PRODUCERS).map(|_| Mutex::new(Vec::<(u64, u32)>::new())).collect::<Vec<_>>());

    let rss_before = current_rss_bytes();
    let mut scope = pool.scope();

    let base = TOTAL / PRODUCERS;
    let rem = TOTAL % PRODUCERS;
    let mut next_id = 0usize;
    for p in 0..PRODUCERS {
        let count = base + usize::from(p < rem);
        let start_id = next_id;
        next_id += count;
        let ch_c = Arc::clone(&ch);
        let drops_c = Arc::clone(&drops);
        let rem_p = Arc::clone(&remaining_producers);
        let mut seq = 0usize;
        let mut waiting = false;
        scope.spawn(
            0,
            |_| {},
            Box::new(move |frame| {
                let tid = frame.id;
                loop {
                    if waiting {
                        match ch_c.take_send_wait_outcome(tid) {
                            Some(SendWaitOutcome::Ok) => {
                                waiting = false;
                                seq += 1;
                            }
                            Some(SendWaitOutcome::Closed(m))
                            | Some(SendWaitOutcome::TimedOut(m))
                            | Some(SendWaitOutcome::Cancelled(m)) => {
                                drop(m);
                                panic!("unexpected unaccepted send in stress test");
                            }
                            None => return TaskPoll::Pending,
                        }
                    }
                    if seq >= count {
                        if rem_p.fetch_sub(1, Ordering::AcqRel) == 1 {
                            ch_c.close(Some(tid));
                        }
                        return TaskPoll::Completed;
                    }
                    let msg = OwnedMsg {
                        producer: p,
                        seq: seq as u32,
                        id: (start_id + seq) as u32,
                        drops: Arc::clone(&drops_c),
                    };
                    match ch_c.poll_send_wait(tid, msg, None, 0, frame.cancelled) {
                        SendWaitState::Ok => {
                            seq += 1;
                            if (seq & 63) == 0 {
                                return TaskPoll::Yielded;
                            }
                        }
                        SendWaitState::Pending => {
                            waiting = true;
                            return TaskPoll::Pending;
                        }
                        SendWaitState::Closed(_)
                        | SendWaitState::TimedOut(_)
                        | SendWaitState::Cancelled(_) => {
                            panic!("unexpected rejection before close");
                        }
                    }
                }
            }),
        );
    }
    assert_eq!(next_id, TOTAL);

    for _ in 0..CONSUMERS {
        let ch_c = Arc::clone(&ch);
        let bits = Arc::clone(&received_bits);
        let dups = Arc::clone(&dup_count);
        let recvd = Arc::clone(&recv_count);
        let lseq = Arc::clone(&last_seq);
        let mut local_n = 0usize;
        scope.spawn(
            0,
            |_| {},
            Box::new(move |frame| {
                let tid = frame.id;
                loop {
                    match ch_c.poll_recv_wait_sequenced(tid, None, 0, frame.cancelled) {
                        (RecvWaitState::Item(msg), dseq) => {
                            if bits[msg.id as usize].swap(true, Ordering::AcqRel) {
                                dups.fetch_add(1, Ordering::Relaxed);
                            }
                            lseq[msg.producer]
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push((dseq, msg.seq));
                            drop(msg);
                            recvd.fetch_add(1, Ordering::Relaxed);
                            local_n += 1;
                            if (local_n & 63) == 0 {
                                return TaskPoll::Yielded;
                            }
                        }
                        (RecvWaitState::Closed, _) => return TaskPoll::Completed,
                        (RecvWaitState::Pending, _) => return TaskPoll::Pending,
                        (RecvWaitState::TimedOut | RecvWaitState::Cancelled, _) => {
                            panic!("unexpected timeout/cancel in stress test");
                        }
                    }
                }
            }),
        );
    }

    scope.join_all().expect("stress scope");
    let rss_after = current_rss_bytes();
    let stats = ch.stats();

    let mut order_errors = 0usize;
    for p in 0..PRODUCERS {
        let mut entries = last_seq[p].lock().unwrap_or_else(|e| e.into_inner());
        entries.sort_unstable_by_key(|&(dseq, _)| dseq);
        for (idx, &(_, s)) in entries.iter().enumerate() {
            if s as usize != idx {
                order_errors += 1;
            }
        }
    }

    assert_eq!(dup_count.load(Ordering::Relaxed), 0, "duplicate delivery detected");
    assert_eq!(order_errors, 0, "per-producer FIFO violated at dequeue sequence");
    assert_eq!(recv_count.load(Ordering::Relaxed), TOTAL, "missing messages");
    assert!(received_bits.iter().all(|b| b.load(Ordering::Acquire)), "multiset incomplete");
    assert_eq!(drops.load(Ordering::Relaxed), TOTAL, "owned drop count mismatch");
    assert!(stats.peak_len <= 1, "queue exceeded cap=1: {}", stats.peak_len);
    assert!(stats.peak_send_waiters <= PRODUCERS, "send waiters exceeded {PRODUCERS}: {}", stats.peak_send_waiters);
    assert!(stats.peak_recv_waiters <= CONSUMERS, "recv waiters exceeded {CONSUMERS}: {}", stats.peak_recv_waiters);
    assert_eq!(stats.send_waiters, 0, "stranded send waiters");
    assert_eq!(stats.recv_waiters, 0, "stranded recv waiters");
    assert_eq!(stats.send_outcomes, 0, "stranded send outcomes");
    assert_eq!(stats.recv_handoffs, 0, "stranded recv handoffs");
    assert_eq!(pool.parked_count(), 0, "stranded parked tasks");
    if let (Some(b), Some(a)) = (rss_before, rss_after) {
        let max_allowed = b + 64 * 1024 * 1024;
        assert!(a <= max_allowed, "RSS grew excessively: before={b} after={a}");
    }
}

#[test]
fn single_worker_both_creation_orders_nested_joins_and_cancel_while_parked() {
    for producers_first in [true, false] {
        let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 1 }, None);
        let ctx = pool.ctx();
        let ch = Arc::new(Chan::with_runtime_and_timers(
            1,
            "one_worker",
            ctx.waker(),
            Some(ctx.wait_graph()),
            None,
            ctx.timer_hooks(),
        ));
        let sum = Arc::new(AtomicUsize::new(0));
        let mut scope = pool.scope();
        let spawn_prods = |s: &slime_tasks::TaskScope| {
            for p in 0..8usize {
                let c = Arc::clone(&ch);
                let mut i = 1usize;
                let mut waiting = false;
                s.spawn(
                    0,
                    |_| {},
                    Box::new(move |f| loop {
                        if waiting {
                            match c.take_send_wait_outcome(f.id) {
                                Some(SendWaitOutcome::Ok) => {
                                    waiting = false;
                                    i += 1;
                                }
                                Some(_) => panic!("unexpected send fail"),
                                None => return TaskPoll::Pending,
                            }
                        }
                        if i > 20 {
                            return TaskPoll::Completed;
                        }
                        let v = p * 100 + i;
                        match c.poll_send_wait(f.id, v, None, 0, f.cancelled) {
                            SendWaitState::Ok => i += 1,
                            SendWaitState::Pending => {
                                waiting = true;
                                return TaskPoll::Pending;
                            }
                            _ => panic!("unexpected reject"),
                        }
                    }),
                );
            }
        };
        let spawn_cons = |s: &slime_tasks::TaskScope| {
            for _ in 0..8usize {
                let c = Arc::clone(&ch);
                let sum_c = Arc::clone(&sum);
                s.spawn(
                    0,
                    |_| {},
                    Box::new(move |f| loop {
                        match c.poll_recv_wait(f.id, None, 0, f.cancelled) {
                            RecvWaitState::Item(v) => {
                                sum_c.fetch_add(v, Ordering::Relaxed);
                            }
                            RecvWaitState::Pending => return TaskPoll::Pending,
                            RecvWaitState::Closed => return TaskPoll::Completed,
                            _ => panic!("unexpected recv state"),
                        }
                    }),
                );
            }
        };
        if producers_first {
            spawn_prods(&scope);
            // Nested inner scope runs to completion inside single worker pool.
            let mut inner = pool.scope();
            let ic = Arc::new(AtomicUsize::new(0));
            let ic2 = Arc::clone(&ic);
            inner.spawn(0, |_| {}, Box::new(move |_| { ic2.fetch_add(1, Ordering::Relaxed); TaskPoll::Completed }));
            inner.join_all().expect("nested join");
            assert_eq!(ic.load(Ordering::Relaxed), 1);
            spawn_cons(&scope);
        } else {
            spawn_cons(&scope);
            spawn_prods(&scope);
        }
        // Let producers finish by closing after all 160 items are observed.
        let ch_close = Arc::clone(&ch);
        let sum_watch = Arc::clone(&sum);
        let expected: usize = (0..8).flat_map(|p| (1..=20).map(move |i| p * 100 + i)).sum();
        scope.spawn(
            0,
            |_| {},
            Box::new(move |f| {
                if sum_watch.load(Ordering::Acquire) == expected {
                    ch_close.close(Some(f.id));
                    TaskPoll::Completed
                } else {
                    TaskPoll::Yielded
                }
            }),
        );
        scope.join_all().expect("single worker join");
        assert_eq!(sum.load(Ordering::Relaxed), expected);
        assert_eq!(ch.waiter_count(), 0);
        assert_eq!(pool.parked_count(), 0);
    }

    // Cancel while parked releases waiter and preserves owned payload exactly once.
    let drops = Arc::new(AtomicUsize::new(0));
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let ctx = pool.ctx();
    let ch = Arc::new(Chan::with_runtime_and_timers(
        1,
        "cancel_parked",
        ctx.waker(),
        Some(ctx.wait_graph()),
        None,
        ctx.timer_hooks(),
    ));
    assert!(matches!(
        ch.try_send_owned(OwnedMsg { producer: 0, seq: 0, id: 1, drops: Arc::clone(&drops) }),
        SendOwnedResult::Ok
    ));
    let mut scope = pool.scope();
    let c1 = Arc::clone(&ch);
    let d1 = Arc::clone(&drops);
    let mut waiting = false;
    let sender_id = scope.spawn(
        0,
        |_| {},
        Box::new(move |f| {
            if !waiting {
                match c1.poll_send_wait(
                    f.id,
                    OwnedMsg { producer: 1, seq: 0, id: 2, drops: Arc::clone(&d1) },
                    None,
                    0,
                    f.cancelled,
                ) {
                    SendWaitState::Pending => {
                        waiting = true;
                        TaskPoll::Pending
                    }
                    other => panic!("expected Pending, got {}", matches!(other, SendWaitState::Ok)),
                }
            } else {
                match c1.take_send_wait_outcome(f.id) {
                    Some(SendWaitOutcome::Cancelled(m)) => {
                        assert_eq!(m.id, 2);
                        drop(m);
                        TaskPoll::Cancelled
                    }
                    _ => TaskPoll::Cancelled,
                }
            }
        }),
    );
    assert!(pool.step_specific(sender_id));
    assert_eq!(ch.waiter_counts(), (1, 0));
    scope.cancel_all();
    scope.join_all().expect("cancelled scope joins");
    assert_eq!(ch.waiter_counts(), (0, 0));
    // Verify cancelled waiter payload was removed from queue (drop happens on explicit collect/drop).
    match ch.take_send_wait_outcome(sender_id) {
        Some(SendWaitOutcome::Cancelled(m)) => {
            assert_eq!(m.id, 2);
            drop(m);
        }
        _ => {}
    }
    assert_eq!(drops.load(Ordering::Relaxed), 1);
    drop(ch);
    assert_eq!(drops.load(Ordering::Relaxed), 2);
}

#[test]
fn rendezvous_zero_capacity_direct_handoff_and_cancel_preservation() {
    let drops = Arc::new(AtomicUsize::new(0));
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let ctx = pool.ctx();
    let ch = Arc::new(Chan::rendezvous_with_runtime(
        "rdv",
        ctx.waker(),
        Some(ctx.wait_graph()),
        None,
        Some(ctx.timer_hooks()),
    ));
    assert_eq!(ch.capacity(), 0);
    // try_send_owned fails with Full(msg) when no receiver is parked.
    match ch.try_send_owned(OwnedMsg { producer: 0, seq: 0, id: 10, drops: Arc::clone(&drops) }) {
        SendOwnedResult::Full(m) => {
            assert_eq!(m.id, 10);
            drop(m);
        }
        _ => panic!("expected Full on empty rendezvous"),
    }
    assert_eq!(drops.load(Ordering::Relaxed), 1);

    let mut scope = pool.scope();
    let c_r = Arc::clone(&ch);
    let got = Arc::new(Mutex::new(Vec::new()));
    let got_r = Arc::clone(&got);
    let rid = scope.spawn(
        0,
        |_| {},
        Box::new(move |f| match c_r.poll_recv_wait(f.id, None, 0, f.cancelled) {
            RecvWaitState::Item(m) => {
                got_r.lock().unwrap().push(m.id);
                drop(m);
                TaskPoll::Completed
            }
            RecvWaitState::Pending => TaskPoll::Pending,
            RecvWaitState::Closed => TaskPoll::Completed,
            other => panic!("unexpected rdv recv: {other:?}"),
        }),
    );
    // Step receiver first so it parks on zero-cap channel.
    assert!(pool.step_specific(rid));
    assert_eq!(ch.waiter_counts(), (0, 1));
    // Now try_send_owned hands off directly to parked receiver.
    assert!(matches!(
        ch.try_send_owned(OwnedMsg { producer: 0, seq: 1, id: 99, drops: Arc::clone(&drops) }),
        SendOwnedResult::Ok
    ));
    assert_eq!(ch.stats().peak_len, 0);
    // Even if receiver attempts to cancel now, handoff MUST be preserved and never dropped silently!
    let handed = ch.cancel_recv_waiter(rid).expect("committed handoff must survive cancel");
    assert_eq!(handed.id, 99);
    drop(handed);
    assert_eq!(drops.load(Ordering::Relaxed), 2);
    ch.close(None);
    scope.join_all().expect("rdv scope");
    assert_eq!(ch.stats().peak_len, 0);
    assert_eq!(ch.waiter_count(), 0);
}

#[test]
fn forced_timeout_and_close_races_across_seeds_and_worker_counts() {
    for workers in [1usize, 2, 4, 8] {
        for seed in 0u64..12 {
            let drops = Arc::new(AtomicUsize::new(0));
            let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: workers }, None);
            let ctx = pool.ctx();
            let cap = if seed % 3 == 0 { 0 } else { 1 };
            let ch = Arc::new(Chan::with_runtime_and_timers(
                cap,
                "race",
                ctx.waker(),
                Some(ctx.wait_graph()),
                None,
                ctx.timer_hooks(),
            ));
            let accepted = Arc::new(AtomicUsize::new(0));
            let received = Arc::new(AtomicUsize::new(0));
            let returned = Arc::new(AtomicUsize::new(0));
            let mut scope = pool.scope();
            let base_now = monotonic_now_ns();
            for p in 0..8usize {
                let c = Arc::clone(&ch);
                let d = Arc::clone(&drops);
                let acc = Arc::clone(&accepted);
                let ret = Arc::clone(&returned);
                let dl = base_now + ((seed + p as u64) % 5) * 200_000;
                let mut waiting = false;
                scope.spawn(
                    0,
                    |_| {},
                    Box::new(move |f| {
                        if waiting {
                            match c.take_send_wait_outcome(f.id) {
                                Some(SendWaitOutcome::Ok) => {
                                    acc.fetch_add(1, Ordering::Relaxed);
                                    return TaskPoll::Completed;
                                }
                                Some(SendWaitOutcome::Closed(m))
                                | Some(SendWaitOutcome::TimedOut(m))
                                | Some(SendWaitOutcome::Cancelled(m)) => {
                                    ret.fetch_add(1, Ordering::Relaxed);
                                    drop(m);
                                    return TaskPoll::Completed;
                                }
                                None => return TaskPoll::Pending,
                            }
                        }
                        let msg = OwnedMsg { producer: p, seq: 0, id: p as u32, drops: Arc::clone(&d) };
                        match c.poll_send_wait(f.id, msg, Some(dl), monotonic_now_ns(), f.cancelled) {
                            SendWaitState::Ok => {
                                acc.fetch_add(1, Ordering::Relaxed);
                                TaskPoll::Completed
                            }
                            SendWaitState::Pending => {
                                waiting = true;
                                TaskPoll::Pending
                            }
                            SendWaitState::Closed(m)
                            | SendWaitState::TimedOut(m)
                            | SendWaitState::Cancelled(m) => {
                                ret.fetch_add(1, Ordering::Relaxed);
                                drop(m);
                                TaskPoll::Completed
                            }
                        }
                    }),
                );
            }
            for r in 0..8usize {
                let c = Arc::clone(&ch);
                let rec = Arc::clone(&received);
                let dl = base_now + ((seed + r as u64 * 3) % 5) * 200_000;
                scope.spawn(
                    0,
                    |_| {},
                    Box::new(move |f| match c.poll_recv_wait(f.id, Some(dl), monotonic_now_ns(), f.cancelled) {
                        RecvWaitState::Item(m) => {
                            rec.fetch_add(1, Ordering::Relaxed);
                            drop(m);
                            TaskPoll::Completed
                        }
                        RecvWaitState::Pending => TaskPoll::Pending,
                        RecvWaitState::Closed | RecvWaitState::TimedOut | RecvWaitState::Cancelled => {
                            TaskPoll::Completed
                        }
                    }),
                );
            }
            // Closer races with timeouts and sends.
            let c_close = Arc::clone(&ch);
            let close_at = base_now + (seed % 4) * 200_000;
            scope.spawn(
                0,
                |_| {},
                Box::new(move |f| {
                    if monotonic_now_ns() >= close_at {
                        c_close.close(Some(f.id));
                        TaskPoll::Completed
                    } else {
                        TaskPoll::Yielded
                    }
                }),
            );
            scope.join_all().expect("race join");
            // Drain any remaining buffered items after close.
            while let RecvState::Item(m) = ch.recv_state() {
                received.fetch_add(1, Ordering::Relaxed);
                drop(m);
            }
            assert_eq!(accepted.load(Ordering::Relaxed) + returned.load(Ordering::Relaxed), 8);
            assert_eq!(accepted.load(Ordering::Relaxed), received.load(Ordering::Relaxed));
            assert_eq!(drops.load(Ordering::Relaxed), 8);
            assert_eq!(ch.waiter_count(), 0);
            assert_eq!(pool.parked_count(), 0);
        }
    }
}
