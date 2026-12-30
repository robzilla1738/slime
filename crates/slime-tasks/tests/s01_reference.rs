//! Exhaustive small-interleaving checks for the bounded task reference machine.

use slime_tasks::reference::{
    explore, Classification, RefAction, RefChanId, RefEvent, RefLockId, RefOp, RefScopeId,
    RefState, RefTaskId, RefTaskStatus,
};

fn terminal_all(report: &slime_tasks::reference::ExploreReport) {
    assert!(!report.truncated, "exploration truncated");
    assert!(!report.terminals.is_empty());
    for terminal in &report.terminals {
        assert_eq!(
            terminal.classification,
            Classification::Terminal,
            "unexpected leaf: {:?} trace={:?}",
            terminal.classification,
            terminal.state.trace
        );
        assert!(!terminal.truncated);
    }
}

fn trace_has<F: Fn(&RefEvent) -> bool>(state: &RefState, f: F) -> bool {
    state.trace.iter().any(f)
}

#[test]
fn bounded_and_rendezvous_channels_deliver_exactly_once() {
    for cap in [0usize, 1usize, 2usize] {
        let mut state = RefState::new(2);
        state
            .add_scope(RefScopeId(0), None, None, None)
            .expect("reference state operation");
        state
            .add_chan(RefChanId(0), cap)
            .expect("reference state operation");
        state
            .add_task(
                RefTaskId(1),
                RefScopeId(0),
                vec![RefOp::Send {
                    chan: RefChanId(0),
                    value: 7,
                    deadline: None,
                }],
            )
            .expect("reference state operation");
        state
            .add_task(
                RefTaskId(2),
                RefScopeId(0),
                vec![RefOp::Recv {
                    chan: RefChanId(0),
                    deadline: None,
                }],
            )
            .expect("reference state operation");
        let report = explore(&state, 32, 2048);
        terminal_all(&report);
        for terminal in report.terminals {
            let accepted = terminal
                .state
                .trace
                .iter()
                .filter(|e| matches!(e, RefEvent::SendAccepted { value: 7, .. }))
                .count();
            let received = terminal
                .state
                .trace
                .iter()
                .filter(|e| matches!(e, RefEvent::RecvItem { value: 7, .. }))
                .count();
            assert_eq!(accepted, 1, "cap={cap}");
            assert_eq!(received, 1, "cap={cap}");
            assert_eq!(terminal.state.chan_len(RefChanId(0)), 0);
            assert_eq!(
                terminal.state.task_status(RefTaskId(1)),
                Some(RefTaskStatus::Done)
            );
            assert_eq!(
                terminal.state.task_status(RefTaskId(2)),
                Some(RefTaskStatus::Done)
            );
        }
    }
}

#[test]
fn closed_peers_drain_and_return_unaccepted_values() {
    let mut state = RefState::new(2);
    state
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    state
        .add_chan(RefChanId(0), 0)
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![RefOp::Send {
                chan: RefChanId(0),
                value: 9,
                deadline: None,
            }],
        )
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(2),
            RefScopeId(0),
            vec![RefOp::CloseChan(RefChanId(0))],
        )
        .expect("reference state operation");
    let report = explore(&state, 24, 1024);
    terminal_all(&report);
    for terminal in report.terminals {
        assert!(
            trace_has(&terminal.state, |e| matches!(
                e,
                RefEvent::SendClosed { value: 9, .. }
            )),
            "unaccepted value was not returned: {:?}",
            terminal.state.trace
        );
        assert!(!trace_has(&terminal.state, |e| matches!(
            e,
            RefEvent::SendAccepted { .. }
        )));
    }

    let mut read = RefState::new(2);
    read.add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    read.add_chan(RefChanId(0), 1)
        .expect("reference state operation");
    read.add_task(
        RefTaskId(1),
        RefScopeId(0),
        vec![RefOp::Recv {
            chan: RefChanId(0),
            deadline: None,
        }],
    )
    .expect("reference state operation");
    read.add_task(
        RefTaskId(2),
        RefScopeId(0),
        vec![RefOp::CloseChan(RefChanId(0))],
    )
    .expect("reference state operation");
    let report = explore(&read, 24, 1024);
    terminal_all(&report);
    for terminal in report.terminals {
        assert!(trace_has(&terminal.state, |e| matches!(
            e,
            RefEvent::RecvClosed { .. }
        )));
    }
}

#[test]
fn committed_timeout_precedes_later_readiness_and_fresh_poll_prefers_item() {
    let mut state = RefState::new(2);
    state
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    state
        .add_chan(RefChanId(0), 1)
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![
                RefOp::Recv {
                    chan: RefChanId(0),
                    deadline: Some(10),
                },
                RefOp::Recv {
                    chan: RefChanId(0),
                    deadline: None,
                },
            ],
        )
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(2),
            RefScopeId(0),
            vec![RefOp::Send {
                chan: RefChanId(0),
                value: 42,
                deadline: None,
            }],
        )
        .expect("reference state operation");
    // Park the receiver, commit its timeout, then let the sender fill the
    // buffer. The committed timeout is still delivered once; the next fresh
    // poll takes the buffered item.
    let parked = state
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("receiver parks");
    assert_eq!(
        parked.task_status(RefTaskId(1)),
        Some(RefTaskStatus::Parked)
    );
    let expired = parked
        .transition(RefAction::FireTimer(10))
        .expect("timer expires waiter");
    let sent = expired
        .transition(RefAction::Step(RefTaskId(2)))
        .expect("sender fills buffer");
    assert_eq!(sent.chan_len(RefChanId(0)), 1);
    let timed = sent
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("receiver consumes committed timeout");
    assert!(trace_has(&timed, |e| matches!(
        e,
        RefEvent::RecvTimedOut {
            task: RefTaskId(1),
            ..
        }
    )));
    let item = timed
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("fresh poll takes buffered item despite expired deadline");
    assert!(trace_has(&item, |e| matches!(
        e,
        RefEvent::RecvItem {
            task: RefTaskId(1),
            value: 42,
            ..
        }
    )));
    assert_eq!(item.classify(), Classification::Terminal);
    let pos_timeout = item
        .trace
        .iter()
        .position(|e| matches!(e, RefEvent::RecvTimedOut { .. }))
        .expect("reference state operation");
    let pos_item = item
        .trace
        .iter()
        .position(|e| matches!(e, RefEvent::RecvItem { value: 42, .. }))
        .expect("reference state operation");
    assert!(pos_timeout < pos_item, "{:?}", item.trace);

    // Readiness that wins before the timer fires is delivered before the deadline.
    let mut fresh = RefState::new(2);
    fresh
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    fresh
        .add_chan(RefChanId(0), 1)
        .expect("reference state operation");
    fresh
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![RefOp::Recv {
                chan: RefChanId(0),
                deadline: Some(10),
            }],
        )
        .expect("reference state operation");
    fresh
        .add_task(
            RefTaskId(2),
            RefScopeId(0),
            vec![RefOp::Send {
                chan: RefChanId(0),
                value: 42,
                deadline: None,
            }],
        )
        .expect("reference state operation");
    let parked = fresh
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("reference state operation");
    let sent = parked
        .transition(RefAction::Step(RefTaskId(2)))
        .expect("reference state operation");
    let late_timer = sent
        .transition(RefAction::FireTimer(10))
        .expect("timer still fires after wake");
    let item = late_timer
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("woken receiver takes ready item before deadline check");
    assert!(trace_has(&item, |e| matches!(
        e,
        RefEvent::RecvItem { value: 42, .. }
    )));
    assert_eq!(item.classify(), Classification::Terminal);
}

#[test]
fn locks_exclude_others_and_grant_waiters_in_ticket_order() {
    let mut state = RefState::new(3);
    state
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    state
        .add_lock(RefLockId(0))
        .expect("reference state operation");
    for i in 1..=3u8 {
        state
            .add_task(
                RefTaskId(i),
                RefScopeId(0),
                vec![
                    RefOp::Lock(RefLockId(0)),
                    RefOp::Work(u32::from(i)),
                    RefOp::Unlock(RefLockId(0)),
                ],
            )
            .expect("reference state operation");
    }
    let report = explore(&state, 48, 8192);
    terminal_all(&report);
    for terminal in report.terminals {
        assert_eq!(terminal.state.lock_owner(RefLockId(0)), None);
        let mut held = false;
        for event in &terminal.state.trace {
            match event {
                RefEvent::LockAcquire { .. } => {
                    assert!(!held, "two owners at once: {:?}", terminal.state.trace);
                    held = true;
                }
                RefEvent::LockRelease { .. } => {
                    assert!(held);
                    held = false;
                }
                _ => {}
            }
        }
        assert!(!held);
        for value in 1..=3 {
            assert!(trace_has(&terminal.state, |e| matches!(
                e,
                RefEvent::Work { value: v, .. } if *v == value
            )));
        }
    }
}

#[test]
fn cancelled_lock_waiter_never_strands_a_later_ticket() {
    let mut state = RefState::new(3);
    state
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    state
        .add_scope(RefScopeId(1), None, None, None)
        .expect("reference state operation");
    state
        .add_scope(RefScopeId(2), None, None, None)
        .expect("reference state operation");
    state
        .enable_external_cancel(RefScopeId(1))
        .expect("reference state operation");
    state
        .add_lock(RefLockId(0))
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![
                RefOp::Lock(RefLockId(0)),
                RefOp::SleepUntil(5),
                RefOp::Unlock(RefLockId(0)),
            ],
        )
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(2),
            RefScopeId(1),
            vec![RefOp::Lock(RefLockId(0)), RefOp::Unlock(RefLockId(0))],
        )
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(3),
            RefScopeId(2),
            vec![RefOp::Lock(RefLockId(0)), RefOp::Unlock(RefLockId(0))],
        )
        .expect("reference state operation");
    let report = explore(&state, 48, 8192);
    terminal_all(&report);
    for terminal in report.terminals {
        assert_eq!(
            terminal.state.task_status(RefTaskId(3)),
            Some(RefTaskStatus::Done),
            "later waiter was stranded: {:?}",
            terminal.state.trace
        );
        assert!(trace_has(&terminal.state, |e| matches!(
            e,
            RefEvent::LockAcquire {
                task: RefTaskId(3),
                ..
            }
        )));
    }
}

#[test]
fn cancellation_runs_cleanups_in_reverse_and_preserves_accepted_values() {
    let mut state = RefState::new(2);
    state
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    state
        .add_scope(RefScopeId(1), None, None, None)
        .expect("reference state operation");
    state
        .enable_external_cancel(RefScopeId(0))
        .expect("reference state operation");
    state
        .add_chan(RefChanId(0), 1)
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![RefOp::Recv {
                chan: RefChanId(0),
                deadline: None,
            }],
        )
        .expect("reference state operation");
    state
        .set_cleanups(RefTaskId(1), vec!["a".into(), "b".into(), "c".into()])
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(2),
            RefScopeId(1),
            vec![
                RefOp::Send {
                    chan: RefChanId(0),
                    value: 5,
                    deadline: None,
                },
                RefOp::CloseChan(RefChanId(0)),
            ],
        )
        .expect("reference state operation");
    let report = explore(&state, 40, 8192);
    terminal_all(&report);
    let mut saw_cleanup = false;
    for terminal in &report.terminals {
        if terminal.state.task_status(RefTaskId(1)) == Some(RefTaskStatus::Cancelled) {
            saw_cleanup = true;
            let cleanups: Vec<&str> = terminal
                .state
                .trace
                .iter()
                .filter_map(|e| match e {
                    RefEvent::CancelCleanup {
                        task: RefTaskId(1),
                        resource,
                    } => Some(resource.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(cleanups, ["c", "b", "a"], "{:?}", terminal.state.trace);
        }
        let accepted = trace_has(&terminal.state, |e| {
            matches!(e, RefEvent::SendAccepted { value: 5, .. })
        });
        if accepted {
            let received = trace_has(&terminal.state, |e| {
                matches!(e, RefEvent::RecvItem { value: 5, .. })
            });
            assert!(
                received || terminal.state.chan_buf(RefChanId(0)) == vec![5],
                "accepted value lost: {:?}",
                terminal.state.trace
            );
        }
    }
    assert!(saw_cleanup, "cancellation path was not explored");
}

#[test]
fn nested_scope_cancellation_reaches_inner_children() {
    let mut state = RefState::new(2);
    state
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    state
        .add_scope(RefScopeId(1), Some(1), None, Some(RefTaskId(1)))
        .expect("reference state operation");
    state
        .enable_external_cancel(RefScopeId(0))
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![RefOp::Admit(RefScopeId(1)), RefOp::JoinScope(RefScopeId(1))],
        )
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(2),
            RefScopeId(1),
            vec![RefOp::Recv {
                chan: RefChanId(0),
                deadline: None,
            }],
        )
        .expect("reference state operation");
    state
        .set_cleanups(RefTaskId(2), vec!["inner".into()])
        .expect("reference state operation");
    let report = explore(&state, 40, 8192);
    terminal_all(&report);
    let mut saw_inner_cancel = false;
    for terminal in &report.terminals {
        if terminal.state.task_status(RefTaskId(2)) == Some(RefTaskStatus::Cancelled) {
            saw_inner_cancel = true;
            assert!(trace_has(&terminal.state, |e| matches!(
                e,
                RefEvent::CancelCleanup { task: RefTaskId(2), resource } if resource == "inner"
            )));
        }
    }
    assert!(saw_inner_cancel);
}

#[test]
fn rolling_admission_progresses_and_true_slot_deadlock_is_reported() {
    let mut progress = RefState::new(2);
    progress
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    progress
        .add_scope(RefScopeId(1), Some(2), None, Some(RefTaskId(1)))
        .expect("reference state operation");
    progress
        .add_chan(RefChanId(0), 1)
        .expect("reference state operation");
    progress
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![
                RefOp::Admit(RefScopeId(1)),
                RefOp::Admit(RefScopeId(1)),
                RefOp::Admit(RefScopeId(1)),
                RefOp::JoinScope(RefScopeId(1)),
            ],
        )
        .expect("reference state operation");
    progress
        .add_task(
            RefTaskId(2),
            RefScopeId(1),
            vec![RefOp::Recv {
                chan: RefChanId(0),
                deadline: None,
            }],
        )
        .expect("reference state operation");
    progress
        .add_task(RefTaskId(3), RefScopeId(1), vec![RefOp::Work(1)])
        .expect("reference state operation");
    progress
        .add_task(
            RefTaskId(4),
            RefScopeId(1),
            vec![RefOp::Send {
                chan: RefChanId(0),
                value: 41,
                deadline: None,
            }],
        )
        .expect("reference state operation");
    let report = explore(&progress, 48, 8192);
    terminal_all(&report);
    for terminal in report.terminals {
        assert!(trace_has(&terminal.state, |e| matches!(
            e,
            RefEvent::RecvItem { value: 41, .. }
        )));
    }

    let mut deadlock = RefState::new(2);
    deadlock
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    deadlock
        .add_scope(RefScopeId(1), Some(2), None, Some(RefTaskId(1)))
        .expect("reference state operation");
    deadlock
        .add_chan(RefChanId(0), 1)
        .expect("reference state operation");
    deadlock
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![
                RefOp::Admit(RefScopeId(1)),
                RefOp::Admit(RefScopeId(1)),
                RefOp::Admit(RefScopeId(1)),
                RefOp::JoinScope(RefScopeId(1)),
            ],
        )
        .expect("reference state operation");
    for id in 2..=3u8 {
        deadlock
            .add_task(
                RefTaskId(id),
                RefScopeId(1),
                vec![RefOp::Recv {
                    chan: RefChanId(0),
                    deadline: None,
                }],
            )
            .expect("reference state operation");
    }
    deadlock
        .add_task(
            RefTaskId(4),
            RefScopeId(1),
            vec![RefOp::Send {
                chan: RefChanId(0),
                value: 41,
                deadline: None,
            }],
        )
        .expect("reference state operation");
    let report = explore(&deadlock, 48, 8192);
    assert!(!report.truncated);
    assert!(!report.terminals.is_empty());
    for terminal in &report.terminals {
        match &terminal.classification {
            Classification::DependencyDeadlock { waits } => {
                assert_eq!(waits.len(), 3, "{waits:?}");
                assert!(waits
                    .iter()
                    .any(|w| w.task == RefTaskId(1) && w.wait.contains("task slot")));
                assert_eq!(
                    waits
                        .iter()
                        .filter(|w| w.wait.contains("recv on channel"))
                        .count(),
                    2
                );
            }
            other => panic!("expected dependency deadlock, got {other:?}"),
        }
    }
}

#[test]
fn ready_task_progresses_while_sibling_sleeps_and_starvation_is_distinct() {
    let mut state = RefState::new(1);
    state
        .add_scope(RefScopeId(0), None, Some(1), None)
        .expect("reference state operation");
    state
        .add_task(RefTaskId(1), RefScopeId(0), vec![RefOp::SleepUntil(100)])
        .expect("reference state operation");
    state
        .add_task(RefTaskId(2), RefScopeId(0), vec![RefOp::Work(7)])
        .expect("reference state operation");
    let slept = state
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("sleep task runs");
    assert_eq!(slept.task_status(RefTaskId(1)), Some(RefTaskStatus::Parked));
    assert_eq!(
        slept.classify(),
        Classification::Runnable {
            tasks: vec![RefTaskId(2)]
        },
        "a parked sibling must release its running permit and worker"
    );
    let worked = slept
        .transition(RefAction::Step(RefTaskId(2)))
        .expect("ready sibling progresses");
    assert_eq!(worked.task_status(RefTaskId(2)), Some(RefTaskStatus::Done));
    assert!(trace_has(&worked, |e| matches!(
        e,
        RefEvent::Work { value: 7, .. }
    )));
    let timed = worked
        .transition(RefAction::FireTimer(100))
        .expect("timer wakes sleep");
    assert_eq!(
        timed.task_status(RefTaskId(1)),
        Some(RefTaskStatus::Runnable)
    );
    let done = timed
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("sleep completes after deadline");
    assert_eq!(done.classify(), Classification::Terminal);

    let mut starve = RefState::new(1);
    starve
        .add_scope(RefScopeId(0), None, Some(1), None)
        .expect("reference state operation");
    starve
        .add_task(RefTaskId(1), RefScopeId(0), vec![RefOp::BlockingHold])
        .expect("reference state operation");
    starve
        .add_task(RefTaskId(2), RefScopeId(0), vec![RefOp::Work(3)])
        .expect("reference state operation");
    let held = starve
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("blocking foreign call starts");
    assert_eq!(
        held.classify(),
        Classification::SchedulerStarvation {
            ready: vec![RefTaskId(2)],
            blockers: vec![RefTaskId(1)],
        }
    );
    let woken = held
        .transition(RefAction::WakeExternal(RefTaskId(1)))
        .expect("foreign call returns");
    assert_eq!(
        woken.classify(),
        Classification::Runnable {
            tasks: vec![RefTaskId(2)]
        }
    );
    let done = woken
        .transition(RefAction::Step(RefTaskId(2)))
        .expect("ready task now runs");
    assert_eq!(done.classify(), Classification::Terminal);

    let mut timer = RefState::new(1);
    timer
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    timer
        .add_chan(RefChanId(0), 1)
        .expect("reference state operation");
    timer
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![RefOp::Recv {
                chan: RefChanId(0),
                deadline: Some(50),
            }],
        )
        .expect("reference state operation");
    let parked = timer
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("receiver parks");
    assert_eq!(
        parked.classify(),
        Classification::ExternallyBlockedTimer { deadline: 50 }
    );
}

#[test]
fn deterministic_failure_selection_uses_lowest_spawn_ordinal() {
    let mut state = RefState::new(2);
    state
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    state
        .add_scope(RefScopeId(1), None, None, Some(RefTaskId(1)))
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![RefOp::JoinScope(RefScopeId(1))],
        )
        .expect("reference state operation");
    state
        .add_task(RefTaskId(2), RefScopeId(1), vec![RefOp::Trap(9)])
        .expect("reference state operation");
    state
        .add_task(RefTaskId(3), RefScopeId(1), vec![RefOp::Trap(2)])
        .expect("reference state operation");
    let report = explore(&state, 24, 2048);
    assert!(!report.truncated);
    for terminal in &report.terminals {
        assert_eq!(terminal.classification, Classification::Terminal);
        assert!(trace_has(&terminal.state, |e| matches!(
            e,
            RefEvent::Trap {
                task: RefTaskId(2),
                code: 9
            }
        )));
        assert!(trace_has(&terminal.state, |e| matches!(
            e,
            RefEvent::Trap {
                task: RefTaskId(3),
                code: 2
            }
        )));
        assert!(
            trace_has(&terminal.state, |e| matches!(
                e,
                RefEvent::Trap {
                    task: RefTaskId(1),
                    code: 9
                }
            )),
            "join did not select lowest spawn ordinal: {:?}",
            terminal.state.trace
        );
        assert!(!trace_has(&terminal.state, |e| matches!(
            e,
            RefEvent::Trap {
                task: RefTaskId(1),
                code: 2
            }
        )));
    }
}

#[test]
fn nested_scope_failure_propagates_and_cancels_pending_children() {
    let mut state = RefState::new(2);
    state
        .add_scope(RefScopeId(0), None, None, None)
        .expect("reference state operation");
    state
        .add_scope(RefScopeId(1), Some(1), None, Some(RefTaskId(1)))
        .expect("reference state operation");
    state
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![RefOp::Admit(RefScopeId(1)), RefOp::JoinScope(RefScopeId(1))],
        )
        .expect("reference state operation");
    state
        .add_task(RefTaskId(2), RefScopeId(1), vec![RefOp::Trap(7)])
        .expect("reference state operation");
    state
        .set_cleanups(RefTaskId(2), vec!["resource".into()])
        .expect("reference state operation");
    state
        .add_task(RefTaskId(3), RefScopeId(1), vec![RefOp::Work(1)])
        .expect("reference state operation");
    let report = explore(&state, 32, 4096);
    terminal_all(&report);
    for terminal in report.terminals {
        assert_eq!(
            terminal.state.task_status(RefTaskId(3)),
            Some(RefTaskStatus::Cancelled),
            "unadmitted child must be cancelled"
        );
        assert!(trace_has(&terminal.state, |e| matches!(
            e,
            RefEvent::CancelCleanup { task: RefTaskId(2), resource } if resource == "resource"
        )));
        assert!(trace_has(&terminal.state, |e| matches!(
            e,
            RefEvent::Trap {
                task: RefTaskId(1),
                code: 7
            }
        )));
    }
}

#[test]
fn cancellation_finishes_external_and_blocking_waits() {
    let mut external = RefState::new(1);
    external
        .add_scope(RefScopeId(0), None, None, None)
        .expect("scope");
    external
        .enable_external_cancel(RefScopeId(0))
        .expect("cancel");
    external
        .add_task(RefTaskId(1), RefScopeId(0), vec![RefOp::ExternalWait])
        .expect("task");
    external
        .set_cleanups(RefTaskId(1), vec!["socket".into()])
        .expect("cleanup");
    let parked = external
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("external wait parks");
    assert_eq!(
        parked.classify(),
        Classification::ExternallyBlockedExternal {
            tasks: vec![RefTaskId(1)]
        }
    );
    let cancelled = parked
        .transition(RefAction::CancelScope(RefScopeId(0)))
        .expect("cancel request");
    let finished = cancelled
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("cancel step");
    assert_eq!(
        finished.task_status(RefTaskId(1)),
        Some(RefTaskStatus::Cancelled)
    );
    assert!(trace_has(&finished, |e| matches!(
        e,
        RefEvent::CancelCleanup { task: RefTaskId(1), resource } if resource == "socket"
    )));
    assert_eq!(finished.classify(), Classification::Terminal);

    let mut blocking = RefState::new(1);
    blocking
        .add_scope(RefScopeId(0), None, Some(1), None)
        .expect("scope");
    blocking
        .enable_external_cancel(RefScopeId(0))
        .expect("cancel");
    blocking
        .add_task(RefTaskId(1), RefScopeId(0), vec![RefOp::BlockingHold])
        .expect("task");
    blocking
        .set_cleanups(RefTaskId(1), vec!["foreign".into()])
        .expect("cleanup");
    let held = blocking
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("blocking starts");
    let cancelled = held
        .transition(RefAction::CancelScope(RefScopeId(0)))
        .expect("cancel request");
    let returned = cancelled
        .transition(RefAction::WakeExternal(RefTaskId(1)))
        .expect("blocking call returns");
    assert_eq!(
        returned.task_status(RefTaskId(1)),
        Some(RefTaskStatus::Cancelled)
    );
    assert!(trace_has(&returned, |e| matches!(
        e,
        RefEvent::CancelCleanup { task: RefTaskId(1), resource } if resource == "foreign"
    )));
    assert_eq!(returned.classify(), Classification::Terminal);
}

#[test]
fn nested_join_waits_for_inner_cleanup_when_outer_sibling_traps() {
    let mut state = RefState::new(2);
    state
        .add_scope(RefScopeId(0), None, None, None)
        .expect("outer");
    state
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![RefOp::JoinScope(RefScopeId(1))],
        )
        .expect("parent");
    state
        .add_scope(RefScopeId(1), None, None, Some(RefTaskId(1)))
        .expect("inner");
    state
        .add_task(RefTaskId(2), RefScopeId(1), vec![RefOp::ExternalWait])
        .expect("inner child");
    state
        .set_cleanups(RefTaskId(2), vec!["inner_res".into()])
        .expect("cleanup");
    state
        .add_task(RefTaskId(3), RefScopeId(0), vec![RefOp::Trap(9)])
        .expect("trapper");

    let joined = state
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("parent joins inner");
    assert_eq!(joined.task_status(RefTaskId(1)), Some(RefTaskStatus::Parked));
    let child_parked = joined
        .transition(RefAction::Step(RefTaskId(2)))
        .expect("inner child parks");
    let trapped = child_parked
        .transition(RefAction::Step(RefTaskId(3)))
        .expect("outer sibling traps");

    // Parent must remain parked while inner child still has pending cleanup.
    assert_eq!(trapped.task_status(RefTaskId(1)), Some(RefTaskStatus::Parked));
    assert_eq!(trapped.scope_live(RefScopeId(1)), Some(1));
    assert!(trapped.scope_live(RefScopeId(0)).unwrap_or(0) >= 1);

    let child_cancelled = trapped
        .transition(RefAction::Step(RefTaskId(2)))
        .expect("inner child cancels");
    assert_eq!(
        child_cancelled.task_status(RefTaskId(2)),
        Some(RefTaskStatus::Cancelled)
    );
    assert_eq!(child_cancelled.scope_live(RefScopeId(1)), Some(0));
    assert!(trace_has(&child_cancelled, |e| matches!(
        e,
        RefEvent::CancelCleanup { task: RefTaskId(2), resource } if resource == "inner_res"
    )));
    assert_eq!(
        child_cancelled.task_status(RefTaskId(1)),
        Some(RefTaskStatus::Runnable)
    );

    let done = child_cancelled
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("parent exits after inner cleanup");
    assert_eq!(done.task_status(RefTaskId(1)), Some(RefTaskStatus::Cancelled));
    assert_eq!(done.scope_live(RefScopeId(0)), Some(0));
    assert_eq!(done.classify(), Classification::Terminal);
}

#[test]
fn reentrant_lock_traps_panic_5_instead_of_deadlocking() {
    let mut state = RefState::new(1);
    state
        .add_scope(RefScopeId(0), None, None, None)
        .expect("scope");
    state.add_lock(RefLockId(0)).expect("lock");
    state
        .add_task(
            RefTaskId(1),
            RefScopeId(0),
            vec![RefOp::Lock(RefLockId(0)), RefOp::Lock(RefLockId(0))],
        )
        .expect("task");

    let held = state
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("acquire lock");
    assert_eq!(held.lock_owner(RefLockId(0)), Some(RefTaskId(1)));
    let trapped = held
        .transition(RefAction::Step(RefTaskId(1)))
        .expect("reenter lock traps");
    assert_eq!(
        trapped.task_status(RefTaskId(1)),
        Some(RefTaskStatus::Trapped)
    );
    assert_eq!(trapped.lock_owner(RefLockId(0)), None);
    assert!(trace_has(&trapped, |e| matches!(
        e,
        RefEvent::Trap {
            task: RefTaskId(1),
            code: 5
        }
    )));
    assert_eq!(trapped.classify(), Classification::Terminal);
}
