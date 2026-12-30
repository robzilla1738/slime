//! Independent adversarial tests for S01 (`s01-reviewer`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slime_tasks::reference::{
    explore, Classification, RefChanId, RefEvent, RefLockId, RefOp, RefScopeId, RefState,
    RefTaskId, RefTaskStatus,
};
use slime_tasks::{
    Chan, Lock, RecvState, RecvWaitState, SendOwnedResult, SendWaitOutcome, SendWaitState, TaskId,
    TaskPool, WaitGraph,
};

#[test]
fn nested_scope_cancellation_waits_for_inner_cleanup() {
    let outer = RefScopeId(0);
    let inner = RefScopeId(1);
    let parent = RefTaskId(0);
    let killer = RefTaskId(1);
    let child = RefTaskId(2);

    let mut st = RefState::new(2);
    st.add_scope(outer, None, None, None).expect("outer scope");
    st.add_scope(inner, None, None, Some(parent))
        .expect("inner scope");
    st.add_task(parent, outer, vec![RefOp::JoinScope(inner)])
        .expect("parent task");
    st.add_task(killer, outer, vec![RefOp::Trap(7)])
        .expect("killer task");
    st.add_task(child, inner, vec![RefOp::Work(1), RefOp::Work(2)])
        .expect("child task");
    st.set_cleanups(child, vec!["inner_first".into(), "inner_second".into()])
        .expect("cleanups");

    let report = explore(&st, 24, 4096);
    assert!(!report.truncated, "exploration truncated unexpectedly");
    assert!(!report.terminals.is_empty());

    // Every explored state must keep `parent` alive until `child` finishes cleanup.
    for term in &report.terminals {
        assert!(
            matches!(term.classification, Classification::Terminal),
            "unexpected non-terminal state: {:?}",
            term.classification
        );
    }

    // Walk step-by-step forcing killer -> parent before child finishes.
    let mut cur = st.clone();
    cur = cur
        .transition(slime_tasks::reference::RefAction::Step(parent))
        .expect("parent parks on JoinScope(inner)");
    cur = cur
        .transition(slime_tasks::reference::RefAction::Step(killer))
        .expect("killer traps and requests cancellation of outer + inner");
    assert_eq!(cur.task_status(child), Some(RefTaskStatus::Runnable));
    assert_eq!(cur.task_status(parent), Some(RefTaskStatus::Parked));
    assert!(
        cur.transition(slime_tasks::reference::RefAction::Step(parent))
            .is_err(),
        "parent must remain parked until inner child finishes cleanup"
    );
    cur = cur
        .transition(slime_tasks::reference::RefAction::Step(child))
        .expect("inner child observes cancellation and runs LIFO cleanups");
    assert_eq!(cur.task_status(child), Some(RefTaskStatus::Cancelled));
    assert_eq!(cur.scope_live(inner), Some(0));
    assert_eq!(cur.task_status(parent), Some(RefTaskStatus::Runnable));
    cur = cur
        .transition(slime_tasks::reference::RefAction::Step(parent))
        .expect("parent now observes completed inner scope and cancels");
    assert_eq!(cur.task_status(parent), Some(RefTaskStatus::Cancelled));
    assert_eq!(cur.scope_live(outer), Some(0));
}

#[test]
fn reentrant_lock_in_reference_model_traps_instead_of_deadlocking() {
    let scope = RefScopeId(0);
    let task = RefTaskId(0);
    let lock = RefLockId(0);

    let mut st = RefState::new(1);
    st.add_scope(scope, None, None, None).expect("scope");
    st.add_lock(lock).expect("lock");
    st.add_task(task, scope, vec![RefOp::Lock(lock), RefOp::Lock(lock)])
        .expect("task");

    let report = explore(&st, 16, 256);
    assert!(!report.truncated);
    assert_eq!(report.terminals.len(), 1);
    let term = &report.terminals[0];
    assert!(
        matches!(term.classification, Classification::Terminal)
            && term.state.task_status(task) == Some(RefTaskStatus::Trapped),
        "re-entrant Lock should trap with Panic(5) per docs/v0.0.10-runtime.md, got classification={:?}, status={:?}",
        term.classification,
        term.state.task_status(task)
    );
}

#[test]
fn mpmc_rendezvous_and_bounded_conservation_exhaustive() {
    for cap in [0usize, 1usize] {
        let scope = RefScopeId(0);
        let ch = RefChanId(0);
        let mut st = RefState::new(2);
        st.add_scope(scope, None, None, None).expect("scope");
        st.add_chan(ch, cap).expect("chan");
        st.add_task(
            RefTaskId(0),
            scope,
            vec![
                RefOp::Send {
                    chan: ch,
                    value: 10,
                    deadline: None,
                },
                RefOp::Send {
                    chan: ch,
                    value: 20,
                    deadline: None,
                },
            ],
        )
        .expect("p0");
        st.add_task(
            RefTaskId(1),
            scope,
            vec![RefOp::Send {
                chan: ch,
                value: 30,
                deadline: None,
            }],
        )
        .expect("p1");
        st.add_task(
            RefTaskId(2),
            scope,
            vec![
                RefOp::Recv {
                    chan: ch,
                    deadline: None,
                },
                RefOp::Recv {
                    chan: ch,
                    deadline: None,
                },
            ],
        )
        .expect("c0");
        st.add_task(
            RefTaskId(3),
            scope,
            vec![RefOp::Recv {
                chan: ch,
                deadline: None,
            }],
        )
        .expect("c1");

        let report = explore(&st, 20, 8192);
        assert!(!report.truncated, "cap={cap} truncated");
        assert!(!report.terminals.is_empty(), "cap={cap} empty");
        for term in &report.terminals {
            assert_eq!(
                term.classification,
                Classification::Terminal,
                "cap={cap} unexpected terminal: {:?}",
                term.classification
            );
            let mut got: Vec<u32> = term
                .state
                .trace
                .iter()
                .filter_map(|ev| match ev {
                    RefEvent::RecvItem { value, .. } => Some(*value),
                    _ => None,
                })
                .collect();
            got.sort();
            assert_eq!(got, vec![10, 20, 30], "cap={cap} conservation mismatch");
        }
    }
}

#[test]
fn rendezvous_handoff_boundary_and_waiter_reuse_in_runtime() {
    assert!(Chan::<u64>::new(0, "zero").is_err());

    let ch = Chan::<String>::rendezvous("rv");
    assert_eq!(
        ch.try_send_owned("no-receiver".into()),
        SendOwnedResult::Full("no-receiver".into())
    );
    assert_eq!(ch.waiter_count(), 0);

    let r1 = TaskId(10);
    let s1 = TaskId(20);
    // Exact deadline boundary: now == deadline times out immediately without parking.
    assert_eq!(
        ch.poll_send_wait(s1, "boundary".into(), Some(100), 100, false),
        SendWaitState::TimedOut("boundary".into())
    );
    assert_eq!(
        ch.poll_recv_wait(r1, Some(100), 100, false),
        RecvWaitState::TimedOut
    );
    assert_eq!(ch.waiter_count(), 0);

    // Same TaskId re-polls cleanly after TimedOut.
    assert_eq!(
        ch.poll_recv_wait(r1, Some(200), 150, false),
        RecvWaitState::Pending
    );
    // Sender commits handoff before cancellation wins.
    assert_eq!(
        ch.poll_send_wait(s1, "committed".into(), None, 160, false),
        SendWaitState::Ok
    );
    // Cancelling receiver after committed handoff MUST return the committed item.
    assert_eq!(ch.cancel_recv_waiter(r1), Some("committed".into()));
    assert_eq!(ch.cancel_recv_waiter(r1), None);

    // Double-cancel / stale expire must not affect a later waiter with the same TaskId.
    assert_eq!(ch.expire_waiters(999), Vec::<TaskId>::new());
    assert_eq!(
        ch.poll_recv_wait(r1, Some(1000), 500, false),
        RecvWaitState::Pending
    );
    assert_eq!(ch.expire_waiters(999), Vec::<TaskId>::new());
    assert_eq!(ch.expire_waiters(1000), vec![r1]);
    assert_eq!(
        ch.poll_recv_wait(r1, Some(2000), 1001, false),
        RecvWaitState::TimedOut
    );
    // Fresh poll after timeout works and observes empty -> Pending.
    assert_eq!(
        ch.poll_recv_wait(r1, Some(2000), 1001, false),
        RecvWaitState::Pending
    );
    assert_eq!(ch.cancel_recv_waiter(r1), None);
    let stats = ch.stats();
    assert_eq!(stats.send_waiters, 0);
    assert_eq!(stats.recv_waiters, 0);
    assert_eq!(stats.send_outcomes, 0);
    assert_eq!(stats.recv_handoffs, 0);
}

#[test]
fn close_wakes_all_waiters_and_drains_fifo_preserving_ownership() {
    let woken = Arc::new(Mutex::new(Vec::<TaskId>::new()));
    let woken_clone = Arc::clone(&woken);
    let ch = Chan::<String>::with_runtime(
        2,
        "fifo",
        Arc::new(move |tid| {
            woken_clone.lock().expect("woken").push(tid);
        }),
        None,
        None,
    )
    .expect("chan");

    assert_eq!(ch.try_send_owned("a".into()), SendOwnedResult::Ok);
    assert_eq!(ch.try_send_owned("b".into()), SendOwnedResult::Ok);
    assert_eq!(
        ch.poll_send_wait(TaskId(1), "c".into(), None, 0, false),
        SendWaitState::Pending
    );
    assert_eq!(
        ch.poll_send_wait(TaskId(2), "d".into(), None, 0, false),
        SendWaitState::Pending
    );

    ch.close(Some(TaskId(99)));
    let woke = woken.lock().expect("woken").clone();
    assert_eq!(woke, vec![TaskId(1), TaskId(2)]);
    assert_eq!(
        ch.take_send_wait_outcome(TaskId(1)),
        Some(SendWaitOutcome::Closed("c".into()))
    );
    assert_eq!(
        ch.take_send_wait_outcome(TaskId(2)),
        Some(SendWaitOutcome::Closed("d".into()))
    );
    assert_eq!(
        ch.try_send_owned("e".into()),
        SendOwnedResult::Closed("e".into())
    );
    assert_eq!(ch.recv_state(), RecvState::Item("a".into()));
    assert_eq!(ch.recv_state(), RecvState::Item("b".into()));
    assert_eq!(ch.recv_state(), RecvState::Closed);

    // Repeated bounded retry loops leave stats clean.
    let ch2 = Chan::<u64>::new(1, "retry").expect("chan");
    for i in 0..200u64 {
        assert_eq!(ch2.try_send_owned(i), SendOwnedResult::Ok);
        assert_eq!(
            ch2.poll_send_wait(TaskId(5), i + 1, Some(10), 0, false),
            SendWaitState::Pending
        );
        assert_eq!(ch2.expire_waiters(10), vec![TaskId(5)]);
        assert_eq!(
            ch2.take_send_wait_outcome(TaskId(5)),
            Some(SendWaitOutcome::TimedOut(i + 1))
        );
        assert_eq!(ch2.recv_state(), RecvState::Item(i));
    }
    let st = ch2.stats();
    assert_eq!(st.len, 0);
    assert_eq!(st.send_waiters, 0);
    assert_eq!(st.recv_waiters, 0);
    assert_eq!(st.send_outcomes, 0);
    assert_eq!(st.recv_handoffs, 0);
}

#[test]
fn cancelled_middle_lock_waiter_does_not_orphan_ticket_and_cycle_excludes_tail() {
    let wg = WaitGraph::new();
    let woken = Arc::new(Mutex::new(Vec::<TaskId>::new()));
    let woken_c = Arc::clone(&woken);
    let lk = Lock::new(
        0u64,
        "L0",
        Some(Arc::new(move |tid| {
            woken_c.lock().expect("woken").push(tid);
        })),
        Some(wg.clone()),
        None,
    );

    let (a, b, c) = (TaskId(1), TaskId(2), TaskId(3));
    assert!(lk.poll_acquire(a));
    assert!(!lk.poll_acquire(b));
    assert!(!lk.poll_acquire(c));

    // Cancel B in the middle of the ticket queue.
    wg.remove_task(b);
    lk.release(a).expect("release A");
    assert_eq!(*woken.lock().expect("woken"), vec![c]);
    assert!(lk.poll_acquire(c));
    lk.release(c).expect("release C");

    // 3-task cycle A -> B -> C -> A with non-cycle tail D -> A.
    let (r1, r2, r3) = (
        slime_tasks::SyncId::next(),
        slime_tasks::SyncId::next(),
        slime_tasks::SyncId::next(),
    );
    let d = TaskId(4);
    wg.add_holder(r1, b);
    wg.add_holder(r2, c);
    wg.add_holder(r3, a);
    wg.set_waiting(a, r1, "r1");
    wg.set_waiting(b, r2, "r2");
    wg.set_waiting(c, r3, "r3");
    wg.set_waiting(d, r3, "r3");
    let report = wg.detect_cycle().expect("cycle expected");
    assert_eq!(report.cycle.len(), 3, "tail D must not be in cycle");
    assert!(
        report.cycle.iter().all(|e| e.task_id != d),
        "tail D leaked into cycle: {:?}",
        report.cycle
    );

    // Diamond DAG with runnable holder must NOT report deadlock.
    let wg2 = WaitGraph::new();
    let shared = slime_tasks::SyncId::next();
    wg2.add_holder(shared, TaskId(100));
    wg2.set_waiting(TaskId(101), shared, "shared");
    wg2.set_waiting(TaskId(102), shared, "shared");
    assert!(wg2.detect_cycle().is_none());
}

#[test]
fn single_worker_ready_sibling_progresses_while_other_parks_on_channel() {
    let pool = TaskPool::new(slime_tasks::ScheduleMode::WorkStealing { threads: 1 }, None);
    let mut scope = pool.scope();
    let done = Arc::new(AtomicBool::new(false));
    let done_c = Arc::clone(&done);
    let gate = Chan::<u64>::with_runtime(1, "gate", pool.wake_callback(), None, None).expect("gate");
    let gate_wait = Arc::clone(&gate);

    let start = Instant::now();
    // Spawn parked task first on a 1-worker pool.
    let _sleeper = scope.spawn(
        0,
        |_| {},
        Box::new(move |frame| {
            match gate_wait.poll_recv_wait(frame.id, None, 0, frame.cancelled) {
                RecvWaitState::Item(_) | RecvWaitState::Closed => slime_tasks::TaskPoll::Completed,
                RecvWaitState::Pending => slime_tasks::TaskPoll::Pending,
                RecvWaitState::Cancelled => slime_tasks::TaskPoll::Cancelled,
                RecvWaitState::TimedOut => slime_tasks::TaskPoll::Completed,
            }
        }),
    );

    let gate_wake = Arc::clone(&gate);
    let _worker = scope.spawn(
        0,
        |_| {},
        Box::new(move |_frame| {
            done_c.store(true, Ordering::SeqCst);
            assert_eq!(gate_wake.try_send_owned(42), SendOwnedResult::Ok);
            gate_wake.close(None);
            slime_tasks::TaskPoll::Completed
        }),
    );

    scope.join_all().expect("join");
    assert!(done.load(Ordering::SeqCst));
    assert!(start.elapsed() < Duration::from_secs(2));
}
