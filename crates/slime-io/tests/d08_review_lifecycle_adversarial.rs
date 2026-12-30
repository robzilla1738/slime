//! Independent blind adversarial tests for D08 (`slime_io::lifecycle`).

use slime_io::lifecycle::{ExitReason, ProcessLifecycle, ShutdownHooks, ShutdownPhase, SignalKind};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn blind_reload_then_mixed_double_signal_preserves_counts_and_first_reason() {
    let lc = ProcessLifecycle::new();
    lc.deliver(SignalKind::Reload);
    assert!(!lc.shutdown_requested());
    assert_eq!(lc.phase(), ShutdownPhase::Running);
    assert_eq!(lc.exit_reason(false), ExitReason::Normal);

    lc.set_hup_closes_console(true);
    lc.deliver(SignalKind::Reload);
    assert!(lc.shutdown_requested());
    assert!(!lc.is_escalated());
    assert_eq!(lc.phase(), ShutdownPhase::Draining);
    assert_eq!(lc.exit_reason(false), ExitReason::ConsoleClose);

    // Second shutdown signal of a different kind escalates while preserving first reason.
    lc.deliver(SignalKind::Interrupt);
    assert!(lc.is_escalated());
    assert_eq!(lc.phase(), ShutdownPhase::Cancelling);
    assert_eq!(lc.shutdown_count(), 2);
    assert_eq!(lc.signal_count(SignalKind::Reload), 1);
    assert_eq!(lc.signal_count(SignalKind::ConsoleClose), 1);
    assert_eq!(lc.signal_count(SignalKind::Interrupt), 1);
    assert_eq!(lc.exit_reason(false), ExitReason::ConsoleCloseTwice);
    assert_eq!(lc.exit_reason(false).exit_code(true), 129);
    assert_eq!(lc.exit_reason(true), ExitReason::ShutdownTimeout);
    assert_eq!(lc.exit_reason(true).exit_code(true), 124);

    assert_eq!(lc.poll_signal(), Some(SignalKind::Reload));
    assert_eq!(lc.poll_signal(), Some(SignalKind::ConsoleClose));
    assert_eq!(lc.poll_signal(), Some(SignalKind::Interrupt));
    assert_eq!(lc.poll_signal(), None);
}

#[test]
fn blind_wait_signal_zero_and_preexisting_delivery() {
    let lc = ProcessLifecycle::new();
    assert_eq!(lc.wait_signal(Duration::ZERO), None);
    lc.deliver(SignalKind::Terminate);
    let t0 = Instant::now();
    assert_eq!(lc.wait_signal(Duration::from_secs(5)), Some(SignalKind::Terminate));
    assert!(t0.elapsed() < Duration::from_millis(100));
}

#[test]
fn blind_second_signal_aborts_long_drain_and_preserves_hook_order() {
    let lc = ProcessLifecycle::new();
    lc.deliver(SignalKind::Terminate);

    let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let cancelled = Arc::new(AtomicU64::new(0));
    let remaining = Arc::new(AtomicU64::new(3));

    let lc_bg = lc.clone();
    let bg = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        lc_bg.deliver(SignalKind::Interrupt);
    });

    let t0 = Instant::now();
    let ev_stop = Arc::clone(&events);
    let ev_db = Arc::clone(&events);
    let ev_rec = Arc::clone(&events);
    let rem_poll = Arc::clone(&remaining);
    let rem_canc = Arc::clone(&remaining);
    let canc_cnt = Arc::clone(&cancelled);
    let lc_rec = lc.clone();
    let rep = lc.run_shutdown(
        Duration::from_secs(5),
        true,
        ShutdownHooks {
            stop_accept: || ev_stop.lock().expect("events lock").push("stop_accept"),
            poll_tasks: || (rem_poll.load(Ordering::SeqCst), 7),
            cancel_tasks: || {
                let left = rem_canc.swap(0, Ordering::SeqCst);
                canc_cnt.store(left, Ordering::SeqCst);
                left
            },
            flush_storage: || {
                ev_db.lock().expect("events lock").push("flush_storage");
                false
            },
            flush_recording: || {
                // Phase must already be Stopped when flush_recording runs.
                assert_eq!(lc_rec.phase(), ShutdownPhase::Stopped);
                ev_rec.lock().expect("events lock").push("flush_recording");
                false
            },
        },
    );
    let elapsed = t0.elapsed();
    bg.join().expect("signal sender thread panicked");

    assert!(elapsed < Duration::from_millis(500), "escalation took {elapsed:?}");
    assert!(rep.escalated);
    assert!(!rep.timed_out);
    assert_eq!(rep.reason, ExitReason::TerminateTwice);
    assert_eq!(rep.exit_code, 143);
    assert_eq!(rep.completed_tasks, 7);
    assert_eq!(rep.cancelled_tasks, 3);
    assert_eq!(cancelled.load(Ordering::SeqCst), 3);
    assert!(!rep.flush_storage_ok);
    assert!(!rep.flush_recording_ok);
    assert_eq!(
        *events.lock().expect("events lock"),
        vec!["stop_accept", "flush_storage", "flush_recording"]
    );
}

#[test]
fn blind_zero_deadline_and_stubborn_task_do_not_hang() {
    let lc = ProcessLifecycle::new();
    lc.deliver(SignalKind::Interrupt);
    let did_cancel = Arc::new(AtomicBool::new(false));
    let did_cancel_c = Arc::clone(&did_cancel);
    let t0 = Instant::now();
    let rep = lc.run_shutdown(
        Duration::ZERO,
        true,
        ShutdownHooks {
            stop_accept: || {},
            poll_tasks: || (5, 2),
            cancel_tasks: || {
                did_cancel_c.store(true, Ordering::SeqCst);
                0 // Task refuses to cancel; must still terminate immediately!
            },
            flush_storage: || true,
            flush_recording: || true,
        },
    );
    assert!(t0.elapsed() < Duration::from_millis(200));
    assert!(did_cancel.load(Ordering::SeqCst));
    assert!(rep.timed_out);
    assert_eq!(rep.reason, ExitReason::ShutdownTimeout);
    assert_eq!(rep.exit_code, 124);
}

#[test]
fn blind_multithreaded_delivery_never_loses_signals() {
    let lc = ProcessLifecycle::new();
    let seen = Arc::new(AtomicUsize::new(0));
    let mut workers = Vec::new();
    for t in 0..4 {
        let lc_t = lc.clone();
        workers.push(thread::spawn(move || {
            for i in 0..250 {
                let sig = match (t + i) % 4 {
                    0 => SignalKind::Interrupt,
                    1 => SignalKind::Terminate,
                    2 => SignalKind::Reload,
                    _ => SignalKind::ConsoleClose,
                };
                lc_t.deliver(sig);
            }
        }));
    }
    for w in workers {
        w.join().expect("delivery worker panicked");
    }
    while lc.poll_signal().is_some() {
        seen.fetch_add(1, Ordering::Relaxed);
    }
    let total = lc.signal_count(SignalKind::Interrupt)
        + lc.signal_count(SignalKind::Terminate)
        + lc.signal_count(SignalKind::Reload)
        + lc.signal_count(SignalKind::ConsoleClose);
    assert_eq!(total, 1000);
    assert_eq!(seen.load(Ordering::Relaxed), 1000);
    assert_eq!(lc.shutdown_count(), 750);
    assert!(lc.is_escalated());
}

#[test]
fn blind_duration_max_must_not_panic() {
    let lc = ProcessLifecycle::new();
    lc.deliver(SignalKind::Terminate);
    let r = catch_unwind(AssertUnwindSafe(|| {
        lc.run_shutdown(
            Duration::MAX,
            false,
            ShutdownHooks {
                stop_accept: || {},
                poll_tasks: || (0, 0),
                cancel_tasks: || 0,
                flush_storage: || true,
                flush_recording: || true,
            },
        )
    }));
    assert!(r.is_ok(), "run_shutdown(Duration::MAX) panicked: overflow in Instant::now() + limit");

    let lc2 = ProcessLifecycle::new();
    let lc2_tx = lc2.clone();
    let tx = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        lc2_tx.deliver(SignalKind::Interrupt);
    });
    let r2 = catch_unwind(AssertUnwindSafe(|| lc2.wait_signal(Duration::MAX)));
    tx.join().expect("signal sender thread panicked");
    let sig = r2.expect("wait_signal(Duration::MAX) panicked: overflow in Instant::now() + timeout");
    assert_eq!(sig, Some(SignalKind::Interrupt));
}
