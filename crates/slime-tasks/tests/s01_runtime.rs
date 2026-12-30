//! Focused runtime controls for the S01 task contract.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use slime_tasks::{
    Chan, Lock, RecvWaitState, ScheduleMode, SendWaitState, TaskError, TaskId, TaskPoll, TaskPool,
};

#[test]
fn deterministic_failure_selection_reports_lowest_task_id_in_either_step_order() {
    for reverse in [false, true] {
        let pool = TaskPool::new(ScheduleMode::Deterministic, None);
        let mut scope = pool.scope();
        let low = scope.spawn(
            0,
            |frame| frame.resumable = true,
            Box::new(|_| TaskPoll::Trapped("low".into())),
        );
        let high = scope.spawn(
            0,
            |frame| frame.resumable = true,
            Box::new(|_| TaskPoll::Trapped("high".into())),
        );
        assert!(low < high);
        let order = if reverse { [high, low] } else { [low, high] };
        for task in order {
            assert!(pool.step_specific(task));
        }
        let error = scope.join_all().expect_err("scope must fail");
        match error {
            TaskError::Trapped(trap) => {
                assert_eq!(trap.task_id, low, "reverse={reverse}");
                assert_eq!(trap.message, "low");
            }
            other => panic!("expected trapped error, got {other:?}"),
        }
    }
}

#[test]
fn ready_task_progresses_while_sibling_parks_with_one_worker() {
    for mode in [
        ScheduleMode::WorkStealing { threads: 1 },
        ScheduleMode::Deterministic,
    ] {
        let pool = TaskPool::new(mode, None);
        let ctx = pool.ctx();
        let waker = ctx.waker();
        let ch: Arc<Chan<u64>> = Chan::with_runtime(1, "gate", waker, None, None).expect("channel");
        let progressed = Arc::new(AtomicBool::new(false));
        let received = Arc::new(AtomicU64::new(0));
        let mut scope = pool.scope();
        let sleeper = {
            let ch = Arc::clone(&ch);
            let received = Arc::clone(&received);
            scope.spawn(
                0,
                |_| {},
                Box::new(move |frame| match ch.poll_recv(frame.id) {
                    Ok(Some(value)) => {
                        received.store(value, Ordering::Release);
                        TaskPoll::Completed
                    }
                    Ok(None) => TaskPoll::Pending,
                    Err(_) => TaskPoll::Cancelled,
                }),
            )
        };
        let worker = {
            let ch = Arc::clone(&ch);
            let progressed = Arc::clone(&progressed);
            scope.spawn(
                0,
                |_| {},
                Box::new(move |frame| {
                    if frame.state_tag == 0 {
                        progressed.store(true, Ordering::Release);
                        frame.state_tag = 1;
                        match ch.poll_send(frame.id, 42) {
                            Ok(true) => TaskPoll::Completed,
                            Ok(false) => TaskPoll::Yielded,
                            Err(_) => TaskPoll::Cancelled,
                        }
                    } else {
                        TaskPoll::Completed
                    }
                }),
            )
        };
        if matches!(mode, ScheduleMode::Deterministic) {
            assert!(pool.step_specific(sleeper));
            assert!(pool.step_specific(worker));
            assert!(pool.step_specific(sleeper));
        }
        scope.join_all().expect("both siblings finish");
        assert!(progressed.load(Ordering::Acquire));
        assert_eq!(received.load(Ordering::Acquire), 42);
        assert_eq!(scope.with_frame(worker, |_| ()), Some(()));
    }
}

#[test]
fn timeout_close_and_cancel_preserve_ownership_and_order() {
    let receiver = TaskId(1);
    let sender = TaskId(2);
    for closed in [false, true] {
        let ch: Arc<Chan<u64>> = Chan::rendezvous("race");
        assert!(matches!(
            ch.poll_recv_wait(receiver, Some(10), 10, false),
            RecvWaitState::TimedOut
        ));
        assert!(matches!(
            ch.poll_send_wait(sender, 7, None, 10, false),
            SendWaitState::Pending
        ));
        if closed {
            ch.close(None);
            assert!(matches!(
                ch.take_send_wait_outcome(sender),
                Some(slime_tasks::SendWaitOutcome::Closed(7))
            ));
        } else {
            assert!(matches!(
                ch.poll_recv_wait(receiver, None, 10, false),
                RecvWaitState::Item(7)
            ));
            assert!(matches!(
                ch.take_send_wait_outcome(sender),
                Some(slime_tasks::SendWaitOutcome::Ok)
            ));
        }
    }
    let ch: Arc<Chan<u64>> = Chan::rendezvous("cancel");
    assert!(matches!(
        ch.poll_send_wait(sender, 9, None, 0, false),
        SendWaitState::Pending
    ));
    assert_eq!(ch.cancel_send_waiter(sender), Some(9));
    assert!(matches!(
        ch.poll_send_wait(sender, 10, None, 0, false),
        SendWaitState::Pending
    ));
    ch.close(Some(sender));
    assert!(matches!(
        ch.take_send_wait_outcome(sender),
        Some(slime_tasks::SendWaitOutcome::Closed(10))
    ));
}

#[test]
fn thread_sanitizer_channel_lock_pipeline_has_no_races() {
    for round in 0..64u64 {
        let threads = [1usize, 2, 4][(round as usize) % 3];
        let pool = TaskPool::new(ScheduleMode::WorkStealing { threads }, None);
        let ctx = pool.ctx();
        let ch: Arc<Chan<u64>> =
            Chan::with_runtime(2, "tsan", ctx.waker(), None, None).expect("channel");
        let sum: Arc<Lock<u64>> =
            Lock::new(0, "sum", Some(ctx.waker()), Some(ctx.wait_graph()), None);
        let produced = Arc::new(AtomicUsize::new(0));
        let finished_producers = Arc::new(AtomicUsize::new(0));
        let consumed = Arc::new(AtomicUsize::new(0));
        let items = 64u64;
        let mut scope = pool.scope();
        for p in 0..2u64 {
            let ch = Arc::clone(&ch);
            let produced = Arc::clone(&produced);
            let finished_producers = Arc::clone(&finished_producers);
            scope.spawn(
                16,
                move |frame| {
                    frame
                        .write_u64(slime_tasks::FrameRef::new(0, 0), p)
                        .expect("init");
                },
                Box::new(move |frame| {
                    if frame.state_tag == 1 {
                        match ch.take_send_result(frame.id) {
                            Some(Ok(())) => {
                                frame.state_tag = 0;
                                produced.fetch_add(1, Ordering::Relaxed);
                            }
                            Some(Err(_)) => return TaskPoll::Cancelled,
                            None => return TaskPoll::Pending,
                        }
                    }
                    let next = frame
                        .read_u64(slime_tasks::FrameRef::new(0, 0))
                        .expect("read");
                    if next >= items {
                        if finished_producers.fetch_add(1, Ordering::AcqRel) + 1 == 2 {
                            ch.close(Some(frame.id));
                        }
                        return TaskPoll::Completed;
                    }
                    frame
                        .write_u64(slime_tasks::FrameRef::new(0, 0), next + 2)
                        .expect("store");
                    match ch.poll_send(frame.id, next + 1) {
                        Ok(true) => {
                            produced.fetch_add(1, Ordering::Relaxed);
                            TaskPoll::Yielded
                        }
                        Ok(false) => {
                            frame.state_tag = 1;
                            TaskPoll::Pending
                        }
                        Err(_) => TaskPoll::Cancelled,
                    }
                }),
            );
        }
        for _ in 0..2 {
            let ch = Arc::clone(&ch);
            let sum = Arc::clone(&sum);
            let consumed = Arc::clone(&consumed);
            scope.spawn(
                16,
                |_| {},
                Box::new(move |frame| {
                    if frame.state_tag == 0 {
                        match ch.poll_recv(frame.id) {
                            Ok(Some(value)) => {
                                frame
                                    .write_u64(slime_tasks::FrameRef::new(0, 0), value)
                                    .expect("store");
                                frame.state_tag = 1;
                            }
                            Ok(None) => return TaskPoll::Pending,
                            Err(_) => return TaskPoll::Completed,
                        }
                    }
                    if !sum.poll_acquire(frame.id) {
                        return TaskPoll::Pending;
                    }
                    let value = frame
                        .read_u64(slime_tasks::FrameRef::new(0, 0))
                        .expect("read");
                    sum.with_owner(frame.id, |total| *total += value)
                        .expect("owner");
                    sum.release(frame.id).expect("release");
                    consumed.fetch_add(1, Ordering::Relaxed);
                    frame.state_tag = 0;
                    TaskPoll::Yielded
                }),
            );
        }
        scope.join_all().expect("pipeline join");
        let expected = items * (items + 1) / 2;
        assert_eq!(sum.inspect(|&v| v), expected, "round {round}");
        assert_eq!(consumed.load(Ordering::Acquire) as u64, items);
    }
}

#[test]
fn cancel_and_deadline_do_not_leave_waiters_behind() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 2 }, None);
    let ctx = pool.ctx();
    let ch: Arc<Chan<u64>> = Chan::with_runtime_and_timers(
        0,
        "parked",
        ctx.waker(),
        Some(ctx.wait_graph()),
        None,
        ctx.timer_hooks(),
    );
    let mut scope = pool.scope();
    let a = scope.spawn(
        0,
        |_| {},
        Box::new({
            let ch = Arc::clone(&ch);
            move |frame| match ch.poll_recv(frame.id) {
                Ok(Some(_)) => TaskPoll::Completed,
                Ok(None) => TaskPoll::Pending,
                Err(_) => TaskPoll::Cancelled,
            }
        }),
    );
    let b = scope.spawn(
        0,
        |_| {},
        Box::new({
            let ch = Arc::clone(&ch);
            move |frame| match ch.poll_send_wait(frame.id, 3, Some(5), 1, false) {
                SendWaitState::Pending => TaskPoll::Pending,
                SendWaitState::Ok => TaskPoll::Completed,
                _ => TaskPoll::Cancelled,
            }
        }),
    );
    scope.cancel_all();
    scope.join_all().expect("cancelled scope joins");
    let _ = (a, b);
    assert_eq!(ch.waiter_counts(), (0, 0));
    assert!(matches!(
        ch.poll_recv_wait(TaskId(99), None, 0, false),
        RecvWaitState::Pending
    ));
    assert_eq!(ch.cancel_recv_waiter(TaskId(99)), None);
}
