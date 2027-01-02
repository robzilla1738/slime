//! Independent blind adversarial tests for S07 (`crates/slime-tasks`).
//!
//! Each test probes a distinct failure mode in structured composition,
//! cancellation/drop ordering, deadlines, `select` fairness & wakes,
//! `par_map_scoped`, `spawn_producer`/`pipe_stage`, `spawn_actor`, and
//! `par_for_disjoint`/`par_map`.

#![allow(clippy::unwrap_used)]

use std::collections::HashSet;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use slime_tasks::{
    join_results, monotonic_now_ns, par_for_disjoint, par_map, par_map_scoped, pipe_stage,
    race_in_scope, race_tasks, run_with_deadline, select_recv, spawn_actor, spawn_producer,
    spawn_result, Chan, RaceBranch, RacePoll, ScheduleMode,
    SelectOutcome, SelectResult, SelectSet, TaskError, TaskPool, TaskPriority, TaskStatusSnapshot,
};

struct DropCounter {
    tag: usize,
    drops: Arc<AtomicUsize>,
    order: Option<Arc<Mutex<Vec<usize>>>>,
}

impl Drop for DropCounter {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
        if let Some(o) = &self.order {
            o.lock().unwrap().push(self.tag);
        }
    }
}

/// Probe: `par_map(0, &items, 0, f)` must use multiple worker threads when
/// `available_parallelism() > 1` (`threads == 0` means auto-detect).
#[test]
fn par_map_zero_threads_zero_leaf_uses_multiple_workers() {
    let avail = thread::available_parallelism().map_or(1, usize::from);
    if avail < 2 {
        return;
    }
    let items: Vec<u64> = (0..4096).collect();
    let tids = Arc::new(Mutex::new(HashSet::new()));
    let tids_ref = Arc::clone(&tids);
    let out = par_map(0, &items, 0, move |i, &x| {
        // Burn enough cycles so worker threads actually pick up their slices.
        let mut v = x ^ (i as u64);
        for _ in 0..256 {
            v = v.wrapping_mul(6364136223846793005).wrapping_add(1);
        }
        tids_ref.lock().unwrap().insert(thread::current().id());
        v
    });
    assert_eq!(out.len(), items.len());
    let seen = tids.lock().unwrap().len();
    assert!(
        seen >= 2,
        "par_map(0, .., 0, ..) with available_parallelism={avail} ran on only {seen} thread(s)"
    );
}

/// Probe: `par_for_disjoint` and `par_map` match serial, handle edge lengths,
/// clamp excessive thread requests, and propagate panics cleanly without leaks.
#[test]
fn par_for_disjoint_and_par_map_edges_and_panic_propagation() {
    for &threads in &[0usize, 1, 2, 4, 128] {
        for &leaf in &[0usize, 1, 3, 17] {
            for &len in &[0usize, 1, 2, 3, 5, 7, 16, 17, 129] {
                let mut data: Vec<u64> = (0..len as u64).collect();
                let mut serial = data.clone();
                for (i, slot) in serial.iter_mut().enumerate() {
                    *slot = (*slot).wrapping_mul(31).wrapping_add(i as u64);
                }
                par_for_disjoint(threads, &mut data, leaf, |start, slice| {
                    for (off, slot) in slice.iter_mut().enumerate() {
                        *slot = (*slot).wrapping_mul(31).wrapping_add((start + off) as u64);
                    }
                });
                assert_eq!(data, serial, "par_for_disjoint mismatch t={threads} l={leaf} n={len}");

                let mapped = par_map(threads, &serial, leaf, |i, &x| x ^ (i as u64 * 17));
                let exp: Vec<u64> = serial
                    .iter()
                    .enumerate()
                    .map(|(i, &x)| x ^ (i as u64 * 17))
                    .collect();
                assert_eq!(mapped, exp, "par_map mismatch t={threads} l={leaf} n={len}");
            }
        }
    }

    // Panic propagation and zero double-drop/leak for Drop values.
    let drops = Arc::new(AtomicUsize::new(0));
    let mut vals: Vec<DropCounter> = (0..64)
        .map(|tag| DropCounter {
            tag,
            drops: Arc::clone(&drops),
            order: None,
        })
        .collect();
    let res = catch_unwind(AssertUnwindSafe(|| {
        par_for_disjoint(4, &mut vals, 8, |start, slice| {
            if start <= 33 && 33 < start + slice.len() {
                panic!("boom-disjoint");
            }
            for s in slice {
                s.tag += 1;
            }
        });
    }));
    assert!(res.is_err(), "par_for_disjoint must propagate worker panic");
    drop(vals);
    assert_eq!(drops.load(Ordering::SeqCst), 64);

    let drops2 = Arc::new(AtomicUsize::new(0));
    let src: Vec<u64> = (0..64).collect();
    let res2 = catch_unwind(AssertUnwindSafe(|| {
        let _ = par_map(4, &src, 0, |i, &x| {
            if i == 50 {
                panic!("boom-map");
            }
            DropCounter {
                tag: x as usize,
                drops: Arc::clone(&drops2),
                order: None,
            }
        });
    }));
    assert!(res2.is_err(), "par_map must propagate worker panic");
    assert!(drops2.load(Ordering::SeqCst) >= 1);
}

/// Probe: `run_with_deadline` when `body` returns `Err(err)` while a child task
/// is parked on a channel and the deadline is far in the future.
/// Expected: cancels the child immediately and preserves `Err(err)` (must NOT
/// wait for the deadline or overwrite `err` with `TaskError::TimedOut`).
#[test]
fn run_with_deadline_body_err_cancels_child_promptly_and_preserves_error() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 2 }, None);
    let parent = pool.scope();
    let ch = Chan::<u64>::with_runtime(
        1,
        "dl_block",
        parent.ctx().waker(),
        Some(parent.ctx().wait_graph()),
        None,
    )
    .unwrap();
    let cleaned = Arc::new(AtomicBool::new(false));
    let cleaned_c = Arc::clone(&cleaned);
    let t0 = Instant::now();
    let dl = monotonic_now_ns() + Duration::from_secs(5).as_nanos() as u64;
    let res: Result<(), TaskError> = run_with_deadline(&parent, dl, |scope| {
        let ch_r = Arc::clone(&ch);
        scope.spawn(
            0,
            move |frame| {
                frame.register_on_cancel(
                    1,
                    "child_res",
                    Box::new(move |_| cleaned_c.store(true, Ordering::SeqCst)),
                );
            },
            Box::new(move |frame| {
                match ch_r.poll_recv_wait(frame.id, None, 0, frame.cancelled) {
                    slime_tasks::RecvWaitState::Pending => slime_tasks::TaskPoll::Pending,
                    slime_tasks::RecvWaitState::Cancelled => slime_tasks::TaskPoll::Cancelled,
                    _ => slime_tasks::TaskPoll::Completed,
                }
            }),
        );
        thread::sleep(Duration::from_millis(20));
        Err(TaskError::InvalidConfig("body failed"))
    });
    let elapsed = t0.elapsed();
    assert_eq!(
        res,
        Err(TaskError::InvalidConfig("body failed")),
        "run_with_deadline must preserve body error instead of {res:?} (elapsed={elapsed:?})"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "run_with_deadline waited for deadline ({elapsed:?}) instead of cancelling on body error"
    );
    assert!(cleaned.load(Ordering::SeqCst));
    assert_eq!(pool.stats().live, 0);
}

/// Probe: `spawn_producer` cancelled while parked on a full bounded channel
/// must drop the unaccepted payload promptly (must NOT retain it in
/// `Chan::send_outcomes` while `out` stays alive).
#[test]
fn spawn_producer_cancel_drops_parked_payload_while_channel_alive() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 2 }, None);
    let out = Chan::<DropCounter>::with_runtime(
        1,
        "prod_drop",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .unwrap();
    let drops = Arc::new(AtomicUsize::new(0));
    let produced = Arc::new(AtomicUsize::new(0));
    {
        let mut scope = pool.scope();
        let p_cnt = Arc::clone(&produced);
        let d_cnt = Arc::clone(&drops);
        spawn_producer(&scope, Arc::clone(&out), move |_| {
            let n = p_cnt.fetch_add(1, Ordering::SeqCst);
            Some(DropCounter {
                tag: n,
                drops: Arc::clone(&d_cnt),
                order: None,
            })
        });
        // Wait until producer filled the 1-slot buffer AND parked item #2.
        let deadline = Instant::now() + Duration::from_secs(2);
        while produced.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(produced.load(Ordering::SeqCst), 2, "producer should park on 2nd item");
        scope.cancel_all();
        let _ = scope.join_all();
    }
    // Drain the 1 accepted item so only unaccepted parked items remain if leaked.
    while out.recv_state().is_item() {}
    let total_produced = produced.load(Ordering::SeqCst);
    let total_dropped = drops.load(Ordering::SeqCst);
    assert_eq!(
        total_dropped, total_produced,
        "spawn_producer leaked {} payload(s) inside live Chan::send_outcomes after cancel (produced={total_produced}, dropped={total_dropped})",
        total_produced.saturating_sub(total_dropped)
    );
    drop(out);
    assert_eq!(drops.load(Ordering::SeqCst), total_produced);
}

trait IsItem {
    fn is_item(&self) -> bool;
}
impl<T> IsItem for slime_tasks::RecvState<T> {
    fn is_item(&self) -> bool {
        matches!(self, slime_tasks::RecvState::Item(_))
    }
}

/// Probe: `pipe_stage` cancelled while parked sending a `DropCounter` into a
/// full `output` channel must drop the unaccepted value while `output` lives.
#[test]
fn pipe_stage_cancel_drops_parked_output_payload_while_channels_alive() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 2 }, None);
    let input = Chan::<usize>::with_runtime(
        4,
        "pipe_in",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .unwrap();
    let output = Chan::<DropCounter>::with_runtime(
        1,
        "pipe_out",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .unwrap();
    let drops = Arc::new(AtomicUsize::new(0));
    let transformed = Arc::new(AtomicUsize::new(0));
    let _ = input.try_send_owned(1);
    let _ = input.try_send_owned(2);
    {
        let mut scope = pool.scope();
        let d_cnt = Arc::clone(&drops);
        let t_cnt = Arc::clone(&transformed);
        pipe_stage(&scope, Arc::clone(&input), Arc::clone(&output), move |x| {
            t_cnt.fetch_add(1, Ordering::SeqCst);
            Ok(DropCounter {
                tag: x,
                drops: Arc::clone(&d_cnt),
                order: None,
            })
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while transformed.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(transformed.load(Ordering::SeqCst), 2);
        scope.cancel_all();
        let _ = scope.join_all();
    }
    while output.recv_state().is_item() {}
    let total_transformed = transformed.load(Ordering::SeqCst);
    let total_dropped = drops.load(Ordering::SeqCst);
    assert_eq!(
        total_dropped, total_transformed,
        "pipe_stage leaked {} payload(s) inside live output Chan::send_outcomes after cancel",
        total_transformed.saturating_sub(total_dropped)
    );
    drop(output);
    assert_eq!(drops.load(Ordering::SeqCst), total_transformed);
}

/// Probe: `pipe_stage` cancelled when a sender already committed a rendezvous
/// handoff into `input.recv_handoff` must not leak that payload in `input`.
#[test]
fn pipe_stage_cancel_drops_rendezvous_handoff_payload() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let input = Chan::<DropCounter>::rendezvous_with_runtime(
        "rdv_in",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
        None,
    );
    let output = Chan::<DropCounter>::with_runtime(
        1,
        "rdv_out",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .unwrap();
    let drops = Arc::new(AtomicUsize::new(0));
    {
        let mut scope = pool.scope();
        let sid = pipe_stage(&scope, Arc::clone(&input), Arc::clone(&output), Ok);
        // Run stage once so it parks in input.recv_waiters.
        assert!(pool.step_specific(sid));
        // Commit a rendezvous handoff directly into input.recv_handoff for `sid`.
        assert!(matches!(
            input.try_send_owned(DropCounter {
                tag: 99,
                drops: Arc::clone(&drops),
                order: None,
            }),
            slime_tasks::SendOwnedResult::Ok
        ));
        // Cancel before stage resumes to collect the handoff.
        scope.cancel_all();
        let _ = scope.join_all();
    }
    assert_eq!(
        drops.load(Ordering::SeqCst),
        1,
        "pipe_stage leaked committed rendezvous handoff inside live input channel"
    );
    drop(input);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

/// Probe: `spawn_actor` stops promptly on cancel (does not drain unrelated
/// buffered messages after cancel) and always invokes `on_stop` once.
#[test]
fn spawn_actor_on_stop_once_and_cancel_semantics() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    // 1. Cancelled actor with buffered items.
    let stops = Arc::new(AtomicUsize::new(0));
    let handled = Arc::new(AtomicUsize::new(0));
    {
        let mut scope = pool.scope();
        let s = Arc::clone(&stops);
        let h = Arc::clone(&handled);
        let actor = spawn_actor(
            &scope,
            16,
            0usize,
            move |st, msg: usize| {
                *st += msg;
                h.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            move |_st| {
                s.fetch_add(1, Ordering::SeqCst);
            },
        )
        .unwrap();
        for i in 1..=10 {
            assert!(matches!(actor.try_send(i), slime_tasks::SendOwnedResult::Ok));
        }
        scope.cancel_all();
        let _ = scope.join_all();
    }
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(handled.load(Ordering::SeqCst), 0);

    // 2. Trapping actor runs on_stop exactly once and closes mailbox.
    let stops2 = Arc::new(AtomicUsize::new(0));
    let final_sum = Arc::new(AtomicUsize::new(0));
    let mb_closed;
    {
        let mut scope = pool.scope();
        let s = Arc::clone(&stops2);
        let f = Arc::clone(&final_sum);
        let actor = spawn_actor(
            &scope,
            8,
            0usize,
            |st, msg: usize| {
                if msg == 99 {
                    return Err(TaskError::InvalidConfig("bad msg"));
                }
                *st += msg;
                Ok(())
            },
            move |st| {
                s.fetch_add(1, Ordering::SeqCst);
                f.store(st, Ordering::SeqCst);
            },
        )
        .unwrap();
        let _ = actor.try_send(5);
        let _ = actor.try_send(99);
        let _ = actor.try_send(10);
        let err = scope.join_all().expect_err("actor trap must fail scope");
        assert!(matches!(err, TaskError::Trapped(_)), "got {err:?}");
        mb_closed = actor.is_closed();
    }
    assert!(mb_closed);
    assert_eq!(stops2.load(Ordering::SeqCst), 1);
    assert_eq!(final_sum.load(Ordering::SeqCst), 5);
}

/// Probe: `select_recv` starvation when channel 0 is continuously ready.
#[test]
fn select_recv_fairness_does_not_starve_channel_1() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 2 }, None);
    let c0 = Chan::<u64>::with_runtime(
        4,
        "sel0",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .unwrap();
    let c1 = Chan::<u64>::with_runtime(
        4,
        "sel1",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .unwrap();
    let _ = c1.try_send_owned(999);
    let mut c0_hits = 0usize;
    let mut c1_hits = 0usize;
    for i in 0..100u64 {
        let _ = c0.try_send_owned(i);
        match select_recv(&[Arc::clone(&c0), Arc::clone(&c1)], None, None) {
            SelectOutcome::Ready(0, _) => c0_hits += 1,
            SelectOutcome::Ready(1, _) => c1_hits += 1,
            other => panic!("unexpected select outcome: {other:?}"),
        }
    }
    assert!(
        c1_hits > 0,
        "select_recv completely starved channel 1 (c0_hits={c0_hits}, c1_hits={c1_hits})"
    );
}

/// Probe: `SelectSet::wait` external cancel wake, duplicate channels,
/// re-entrant handler, panic cleanup (`DetachAll`), and rendezvous wake.
#[test]
fn select_set_edge_cases_cleanup_and_external_cancel() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 2 }, None);
    let c0 = Chan::<u64>::with_runtime(
        2,
        "ss0",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .unwrap();
    let c1 = Chan::<u64>::with_runtime(
        2,
        "ss1",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .unwrap();

    // Empty SelectSet and duplicate channels.
    assert_eq!(SelectSet::new().wait(None, None), SelectResult::AllClosed);
    let _ = c0.try_send_owned(7);
    let dup = select_recv(&[Arc::clone(&c0), Arc::clone(&c0)], None, None);
    // select_recv rotates tie-breaking via global NEXT_SELECT_START (compose.rs:408).
    assert!(
        matches!(dup, SelectOutcome::Ready(0 | 1, 7)),
        "expected Ready(0 | 1, 7) from duplicate channel select, got {dup:?}"
    );

    // Re-entrant on_recv closing the channel & sending another item.
    let _ = c0.try_send_owned(11);
    let c0_inner = Arc::clone(&c0);
    let got = Arc::new(AtomicUsize::new(0));
    let got_c = Arc::clone(&got);
    let res = SelectSet::new()
        .on_recv(&c0, move |v| {
            got_c.store(v as usize, Ordering::SeqCst);
            let _ = c0_inner.try_send_owned(12);
            c0_inner.close(None);
        })
        .on_recv(&c1, |_| panic!("should not fire"))
        .wait(None, None);
    assert_eq!(res, SelectResult::Ready(0));
    assert_eq!(got.load(Ordering::SeqCst), 11);
    assert_eq!(c0.recv_state(), slime_tasks::RecvState::Item(12));
    assert_eq!(c0.recv_state(), slime_tasks::RecvState::Closed);

    // Panic in on_recv must detach waiters cleanly.
    let _ = c1.try_send_owned(42);
    let panic_res = catch_unwind(AssertUnwindSafe(|| {
        let _ = SelectSet::new()
            .on_recv(&c1, |_| panic!("handler boom"))
            .wait(None, None);
    }));
    assert!(panic_res.is_err());
    c1.close(None);
    assert_eq!(
        select_recv(&[Arc::clone(&c1)], None, None),
        SelectOutcome::AllClosed
    );

    // Concurrent storm on rendezvous channel.
    let rdv = Chan::<u64>::rendezvous_with_runtime(
        "rdv_sel",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
        None,
    );
    let mut scope = pool.scope();
    let rdv_s = Arc::clone(&rdv);
    scope.spawn(
        0,
        |_| {},
        Box::new(move |frame| {
            if frame.state_tag == 1 {
                return match rdv_s.take_send_wait_outcome(frame.id) {
                    Some(slime_tasks::SendWaitOutcome::Ok) => slime_tasks::TaskPoll::Completed,
                    None => slime_tasks::TaskPoll::Pending,
                    _ => slime_tasks::TaskPoll::Cancelled,
                };
            }
            match rdv_s.poll_send_wait(frame.id, 777, None, 0, frame.cancelled) {
                slime_tasks::SendWaitState::Pending => {
                    frame.state_tag = 1;
                    slime_tasks::TaskPoll::Pending
                }
                slime_tasks::SendWaitState::Ok => slime_tasks::TaskPoll::Completed,
                _ => slime_tasks::TaskPoll::Cancelled,
            }
        }),
    );
    let dl = monotonic_now_ns() + Duration::from_secs(2).as_nanos() as u64;
    assert_eq!(
        select_recv(&[Arc::clone(&rdv)], Some(dl), None),
        SelectOutcome::Ready(0, 777)
    );
    scope.join_all().unwrap();
    assert_eq!(pool.stats().live, 0);

    // Timed-out select with pre-set cancel returns Cancelled.
    let open = Chan::<u64>::with_runtime(
        1,
        "open_cancel",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .unwrap();
    let cancel = AtomicBool::new(true);
    assert_eq!(
        select_recv(&[Arc::clone(&open)], Some(dl), Some(&cancel)),
        SelectOutcome::Cancelled
    );
}

/// Probe: `par_map_scoped` when one item returns `Err(TaskError::Cancelled)`
/// while the scope was NOT externally cancelled must cancel remaining items
/// rather than wastefully executing all remaining items.
#[test]
fn par_map_scoped_item_cancelled_stops_remaining_work() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let parent = pool.scope();
    let executed = Arc::new(AtomicUsize::new(0));
    let exec_c = Arc::clone(&executed);
    let res: Result<Vec<usize>, TaskError> =
        par_map_scoped(&parent, 2, None, (0..20).collect(), move |idx, x, _| {
            exec_c.fetch_add(1, Ordering::SeqCst);
            if idx == 0 {
                Err(TaskError::Cancelled)
            } else {
                Ok(x)
            }
        });
    assert_eq!(res, Err(TaskError::Cancelled));
    let ran = executed.load(Ordering::SeqCst);
    assert!(
        ran <= 4,
        "par_map_scoped ran {ran}/20 items after item 0 returned Err(TaskError::Cancelled)"
    );
    assert_eq!(pool.stats().live, 0);
}

/// Probe: `par_map_scoped` enforces `max_in_flight`, handles errors over
/// deadlines, handles `max_in_flight == 0`, handles pre-cancelled parent, and
/// reproduces deterministically under `Seeded`.
#[test]
fn par_map_scoped_concurrency_bound_errors_and_seeded_determinism() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None);
    let parent = pool.scope();
    assert_eq!(
        par_map_scoped(&parent, 0, None, vec![1], |_, x, _| Ok(x)),
        Err(TaskError::InvalidConfig(
            "par_map_scoped max_in_flight must be >= 1"
        ))
    );
    assert_eq!(
        par_map_scoped(&parent, 4, None, Vec::<i32>::new(), |_, x, _| Ok(x)),
        Ok(Vec::new())
    );

    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let inf_c = Arc::clone(&in_flight);
    let pk_c = Arc::clone(&peak);
    let out = par_map_scoped(&parent, 3, None, (0..40usize).collect(), move |_, x, _| {
        let cur = inf_c.fetch_add(1, Ordering::SeqCst) + 1;
        pk_c.fetch_max(cur, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(2));
        inf_c.fetch_sub(1, Ordering::SeqCst);
        Ok(x * 3)
    })
    .unwrap();
    assert_eq!(out, (0..40usize).map(|x| x * 3).collect::<Vec<_>>());
    assert!(peak.load(Ordering::SeqCst) <= 3);

    // Pre-cancelled parent executes 0 items.
    let mut cancelled_parent = pool.scope();
    cancelled_parent.cancel_all();
    let ran = Arc::new(AtomicUsize::new(0));
    let ran_c = Arc::clone(&ran);
    let res = par_map_scoped(&cancelled_parent, 2, None, vec![1, 2, 3], move |_, x, _| {
        ran_c.fetch_add(1, Ordering::SeqCst);
        Ok(x)
    });
    assert_eq!(res, Err(TaskError::Cancelled));
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    cancelled_parent.join_all().unwrap();

    // Deadline fires on parked items without hanging `gate.1.wait`.
    let dl = monotonic_now_ns() + Duration::from_millis(30).as_nanos() as u64;
    let res_dl = par_map_scoped(&parent, 2, Some(dl), (0..10usize).collect(), |_, x, frame| {
        if frame.cancelled {
            return Err(TaskError::Cancelled);
        }
        Ok(x)
    });
    assert!(res_dl.is_ok() || res_dl == Err(TaskError::TimedOut));
    assert_eq!(pool.stats().live, 0);

    // Seeded determinism.
    let run_seeded = |seed: u64| {
        let p = TaskPool::new(ScheduleMode::Seeded { seed }, None);
        let sc = p.scope();
        let order = Arc::new(Mutex::new(Vec::new()));
        let o = Arc::clone(&order);
        let vals = par_map_scoped(&sc, 4, None, (0..32usize).collect(), move |idx, x, _| {
            o.lock().unwrap().push(idx);
            Ok(x + 1)
        })
        .unwrap();
        assert_eq!(vals, (1..=32).collect::<Vec<_>>());
        let recorded = order.lock().unwrap().clone();
        recorded
    };
    assert_eq!(run_seeded(0x507_CAFE), run_seeded(0x507_CAFE));
}

/// Probe: `race_tasks` / `race_in_scope` empty, loser cleanup LIFO, trap after
/// win vs trap before win, pre-cancelled parent, deadline expiry, seeded replay.
#[test]
fn race_adversarial_lifo_cleanup_traps_deadlines_and_determinism() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None);
    assert!(matches!(
        race_tasks::<i32>(&pool, None, Vec::new()),
        Err(TaskError::InvalidConfig(_))
    ));

    // Loser registers 2 @on_cancel handlers -> must unwind LIFO [2, 1].
    let order = Arc::new(Mutex::new(Vec::new()));
    let o1 = Arc::clone(&order);
    let o2 = Arc::clone(&order);
    let ch = Chan::<u64>::with_runtime(
        1,
        "race_loser",
        pool.ctx().waker(),
        Some(pool.ctx().wait_graph()),
        None,
    )
    .unwrap();
    let winner = race_tasks(
        &pool,
        None,
        vec![
            RaceBranch::with_setup(
                0,
                move |frame| {
                    frame.register_on_cancel(1, "first", Box::new(move |_| o1.lock().unwrap().push(1)));
                    frame.register_on_cancel(2, "second", Box::new(move |_| o2.lock().unwrap().push(2)));
                },
                move |frame| match ch.poll_recv_wait(frame.id, None, 0, frame.cancelled) {
                    slime_tasks::RecvWaitState::Pending => RacePoll::Pending,
                    slime_tasks::RecvWaitState::Cancelled => RacePoll::Cancelled,
                    _ => RacePoll::Ready(99),
                },
            ),
            RaceBranch::new(|_| RacePoll::Ready(42)),
        ],
    )
    .unwrap();
    assert_eq!(winner, (1, 42));
    assert_eq!(*order.lock().unwrap(), vec![2, 1]);
    assert_eq!(pool.stats().live, 0);

    // Pre-cancelled parent cancels race immediately without running branch bodies.
    let ran = Arc::new(AtomicBool::new(false));
    let ran_c = Arc::clone(&ran);
    let mut parent = pool.scope();
    parent.cancel_all();
    let res = race_in_scope(
        &parent,
        None,
        vec![RaceBranch::new(move |_| {
            ran_c.store(true, Ordering::SeqCst);
            RacePoll::Ready(1)
        })],
    );
    assert_eq!(res, Err(TaskError::Cancelled));
    assert!(!ran.load(Ordering::SeqCst));
    parent.join_all().unwrap();

    // Past deadline returns TimedOut.
    let expired = monotonic_now_ns().saturating_sub(1);
    let res_to = race_tasks(&pool, Some(expired), vec![RaceBranch::new(|_| RacePoll::Ready(1))]);
    assert_eq!(res_to, Err(TaskError::TimedOut));

    // Seeded determinism.
    let run_race = |seed: u64| {
        let p = TaskPool::new(ScheduleMode::Seeded { seed }, None);
        race_tasks(
            &p,
            None,
            (0..8usize)
                .map(|i| {
                    let mut ticks = 0u32;
                    RaceBranch::new(move |_| {
                        ticks += 1;
                        if ticks >= 3 {
                            RacePoll::Ready(i)
                        } else {
                            RacePoll::Yielded
                        }
                    })
                })
                .collect(),
        )
        .unwrap()
    };
    assert_eq!(run_race(0xDEAD_BEEF), run_race(0xDEAD_BEEF));
    assert_eq!(pool.stats().live, 0);
}

/// Probe: `spawn_result`, `join_results`, scope hierarchy, `set_deadline`
/// replacement, dropped unjoined scope cleanup, and `inspect_*` snapshots.
#[test]
fn scoped_results_hierarchy_deadline_replace_and_inspection() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    // Child scope created after parent cancel inherits cancellation.
    let mut parent = pool.scope();
    let p_id = parent.id();
    parent.cancel_all();
    let child = parent.child_scope();
    assert!(child.is_cancelled());
    assert!(child.snapshot().cancelled);
    assert_eq!(child.snapshot().parent_id, Some(p_id));
    drop(child);
    assert!(parent.snapshot().child_scopes.is_empty());
    parent.join_all().unwrap();

    // Dropped unjoined scope cancels its children and detaches from parent.
    let mut root = pool.scope();
    let cleaned = Arc::new(AtomicBool::new(false));
    let cl_c = Arc::clone(&cleaned);
    {
        let unjoined = root.child_scope();
        let uid = unjoined.id();
        assert_eq!(root.snapshot().child_scopes, vec![uid]);
        let _tid = unjoined.spawn_with_priority(
            0,
            TaskPriority::Low,
            move |frame| {
                frame.push_call_site("unjoined_worker");
                frame.register_on_cancel(
                    7,
                    "res7",
                    Box::new(move |_| cl_c.store(true, Ordering::SeqCst)),
                );
            },
            Box::new(|_| slime_tasks::TaskPoll::Pending),
        );
        // Check inspection sees the child scope and task before drop.
        assert!(pool.inspect_scope(uid).is_some());
        assert!(pool.inspect_tasks().iter().any(|t| t.scope_id == uid));
    }
    assert!(cleaned.load(Ordering::SeqCst));
    assert!(root.snapshot().child_scopes.is_empty());
    assert_eq!(pool.stats().live, 0);
    root.join_all().unwrap();

    // Replacing deadlines and firing virtual clock.
    let mut dl_scope = pool.scope_with_deadline(100);
    dl_scope.set_deadline(50);
    assert_eq!(pool.fire_expired_timers(49), 0);
    assert!(!dl_scope.timed_out());
    assert_eq!(pool.fire_expired_timers(50), 1);
    assert!(dl_scope.timed_out());
    assert!(dl_scope.is_cancelled());
    assert_eq!(dl_scope.join_all(), Err(TaskError::TimedOut));

    // Late set_deadline on already-cancelled scope does not leak timer.
    let mut done_scope = pool.scope();
    done_scope.cancel_all();
    done_scope.set_deadline(9999);
    assert_eq!(pool.fire_expired_timers(10000), 0);
    done_scope.join_all().unwrap();

    // Typed results & trap propagation.
    let mut ok_scope = pool.scope();
    let h1 = spawn_result(&ok_scope, |_| Ok(10u32));
    let h2 = spawn_result(&ok_scope, |_| Ok(32u32));
    let vals = join_results(&mut ok_scope, vec![h1, h2]).unwrap();
    assert_eq!(vals, vec![Ok(10), Ok(32)]);

    let mut trap_scope = pool.scope();
    let t1 = spawn_result(&trap_scope, |_| Err::<u32, _>(TaskError::InvalidConfig("kapow")));
    let _t2 = spawn_result(&trap_scope, |frame| {
        if frame.cancelled {
            Err(TaskError::Cancelled)
        } else {
            Ok(1u32)
        }
    });
    let err = join_results(&mut trap_scope, vec![t1]).expect_err("trap must fail join");
    assert!(matches!(err, TaskError::Trapped(_)), "got {err:?}");
    let snaps = pool.inspect_tasks();
    assert!(snaps
        .iter()
        .any(|s| s.status == TaskStatusSnapshot::Trapped));
    assert_eq!(pool.stats().live, 0);
}
