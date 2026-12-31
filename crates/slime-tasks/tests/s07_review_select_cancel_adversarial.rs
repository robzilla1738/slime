//! Independent adversarial review tests for `SelectCancelToken`,
//! `select_recv_cancellable`, and `SelectSet::wait_cancellable`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use slime_tasks::{
    monotonic_now_ns, select_recv_cancellable, Chan, RecvState, SelectCancelToken, SelectOutcome,
    SelectResult, SelectSet, SendOwnedResult,
};

#[test]
fn broadcast_cancel_wakes_many_mixed_untimed_and_long_deadline_waiters() {
    let ch_a: Arc<Chan<u64>> = Chan::new(2, "a").expect("chan a");
    let ch_b: Arc<Chan<u64>> = Chan::new(2, "b").expect("chan b");
    let ch_s: Arc<Chan<String>> = Chan::new(2, "s").expect("chan s");
    let cancel = SelectCancelToken::new();
    let ready = Arc::new(Barrier::new(17));
    let woken = Arc::new(AtomicUsize::new(0));
    let long_dl = monotonic_now_ns().saturating_add(60_000_000_000);

    let mut handles = Vec::new();
    for i in 0..16usize {
        let a = Arc::clone(&ch_a);
        let b = Arc::clone(&ch_b);
        let s = Arc::clone(&ch_s);
        let c = Arc::clone(&cancel);
        let bar = Arc::clone(&ready);
        let w = Arc::clone(&woken);
        handles.push(thread::spawn(move || {
            let dl = if i % 2 == 0 { None } else { Some(long_dl) };
            bar.wait();
            if i < 8 {
                let out = select_recv_cancellable(&[a, b], dl, &c);
                assert_eq!(out, SelectOutcome::Cancelled, "worker {i} got {out:?}");
            } else {
                let res = SelectSet::new()
                    .on_recv(&a, |_| {})
                    .on_recv(&s, |_| {})
                    .wait_cancellable(dl, &c);
                assert_eq!(res, SelectResult::Cancelled, "set worker {i} got {res:?}");
            }
            w.fetch_add(1, Ordering::Release);
        }));
    }

    ready.wait();
    thread::sleep(Duration::from_millis(30));
    assert_eq!(woken.load(Ordering::Acquire), 0, "waiters exited before cancel");
    let t0 = Instant::now();
    cancel.cancel();
    // Repeated cancel calls must be idempotent.
    cancel.cancel();
    for h in handles {
        h.join().expect("join waiter");
    }
    let elapsed = t0.elapsed();
    assert_eq!(woken.load(Ordering::Acquire), 16);
    assert!(cancel.is_cancelled());
    assert!(
        elapsed < Duration::from_secs(2),
        "broadcast cancel took too long: {elapsed:?}"
    );
}

#[test]
fn pre_cancelled_and_edge_channel_sets_behave_consistently() {
    let cancel = SelectCancelToken::new();
    cancel.cancel();

    // Empty slices return AllClosed even when pre-cancelled.
    let empty: Vec<Arc<Chan<u64>>> = Vec::new();
    assert_eq!(
        select_recv_cancellable(&empty, None, &cancel),
        SelectOutcome::AllClosed
    );
    assert_eq!(
        SelectSet::new().wait_cancellable(None, &cancel),
        SelectResult::AllClosed
    );

    // All-closed channels return AllClosed even when pre-cancelled.
    let closed: Arc<Chan<u64>> = Chan::new(1, "closed").expect("closed");
    closed.close(None);
    assert_eq!(
        select_recv_cancellable(&[Arc::clone(&closed)], None, &cancel),
        SelectOutcome::AllClosed
    );
    assert_eq!(
        SelectSet::new()
            .on_recv(&closed, |_| {})
            .wait_cancellable(None, &cancel),
        SelectResult::AllClosed
    );

    // Open empty channel returns Cancelled immediately without parking.
    let open: Arc<Chan<u64>> = Chan::new(2, "open").expect("open");
    let t0 = Instant::now();
    assert_eq!(
        select_recv_cancellable(&[Arc::clone(&open), Arc::clone(&closed)], None, &cancel),
        SelectOutcome::Cancelled
    );
    assert!(t0.elapsed() < Duration::from_millis(500));

    // Ready item takes precedence over cancellation (matches AtomicBool cancel semantics).
    assert!(matches!(open.try_send_owned(42), SendOwnedResult::Ok));
    assert_eq!(
        select_recv_cancellable(&[Arc::clone(&open)], None, &cancel),
        SelectOutcome::Ready(0, 42)
    );
    assert!(matches!(open.try_send_owned(99), SendOwnedResult::Ok));
    let mut seen = None;
    let res = SelectSet::new()
        .on_recv(&open, |v| seen = Some(v))
        .wait_cancellable(None, &cancel);
    assert_eq!(res, SelectResult::Ready(0));
    assert_eq!(seen, Some(99));
}

#[test]
fn duplicate_channels_and_panic_detach_leave_clean_state() {
    let ch: Arc<Chan<u64>> = Chan::new(4, "dup").expect("dup");
    let cancel = SelectCancelToken::new();

    // Duplicate channel entries in both select_recv_cancellable and SelectSet::wait_cancellable.
    let c_bg = Arc::clone(&cancel);
    let th = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        c_bg.cancel();
    });
    let out = select_recv_cancellable(&[Arc::clone(&ch), Arc::clone(&ch)], None, &cancel);
    th.join().expect("join dup canceller");
    assert_eq!(out, SelectOutcome::Cancelled);

    // Panic inside SelectSet callback must detach both cancel token and channel waiter.
    let cancel2 = SelectCancelToken::new();
    assert!(matches!(ch.try_send_owned(7), SendOwnedResult::Ok));
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = SelectSet::new()
            .on_recv(&ch, |_| panic!("callback boom"))
            .on_recv(&ch, |_| panic!("dup callback boom"))
            .wait_cancellable(None, &cancel2);
    }));
    assert!(panicked.is_err());

    // Subsequent send and select must work cleanly, and cancel2.cancel() must not panic.
    assert!(matches!(ch.try_send_owned(11), SendOwnedResult::Ok));
    assert_eq!(
        select_recv_cancellable(&[Arc::clone(&ch)], None, &cancel2),
        SelectOutcome::Ready(0, 11)
    );
    cancel2.cancel();
    assert_eq!(ch.recv_state(), RecvState::Empty);

    // Uncancelled token reused across many short selections must detach cleanly every time.
    let cancel3 = SelectCancelToken::new();
    for i in 0..500u64 {
        assert!(matches!(ch.try_send_owned(i), SendOwnedResult::Ok));
        assert_eq!(
            select_recv_cancellable(&[Arc::clone(&ch)], None, &cancel3),
            SelectOutcome::Ready(0, i)
        );
    }
    let dl = monotonic_now_ns().saturating_add(1_000_000);
    assert_eq!(
        select_recv_cancellable(&[Arc::clone(&ch)], Some(dl), &cancel3),
        SelectOutcome::TimedOut
    );
    cancel3.cancel();
}

#[test]
fn lost_wakeup_stress_cancel_send_close_races() {
    let done = Arc::new(AtomicBool::new(false));
    let done_wd = Arc::clone(&done);
    let watchdog = thread::spawn(move || {
        for _ in 0..200 {
            if done_wd.load(Ordering::Acquire) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!("WATCHDOG: SelectCancelToken lost wakeup detected (>10s)!");
    });

    for round in 0..1000u64 {
        let ch1: Arc<Chan<u64>> = Chan::new(1, "r1").expect("r1");
        let ch2: Arc<Chan<u64>> = Chan::new(1, "r2").expect("r2");
        let cancel = SelectCancelToken::new();
        let go = Arc::new(AtomicBool::new(false));

        let c1 = Arc::clone(&ch1);
        let c2 = Arc::clone(&ch2);
        let tok = Arc::clone(&cancel);
        let go_bg = Arc::clone(&go);
        let th = thread::spawn(move || {
            while !go_bg.load(Ordering::Acquire) {
                std::hint::spin_loop();
            }
            match round % 4 {
                0 => tok.cancel(),
                1 => {
                    let _ = c1.try_send_owned(round);
                    tok.cancel();
                }
                2 => {
                    c1.close(None);
                    c2.close(None);
                    tok.cancel();
                }
                _ => {
                    let _ = c2.try_send_owned(round);
                    c1.close(None);
                    tok.cancel();
                }
            }
        });

        go.store(true, Ordering::Release);
        if round % 2 == 0 {
            let out = select_recv_cancellable(&[ch1, ch2], None, &cancel);
            assert!(
                matches!(
                    out,
                    SelectOutcome::Cancelled | SelectOutcome::AllClosed | SelectOutcome::Ready(_, _)
                ),
                "round {round} unexpected {out:?}"
            );
        } else {
            let res = SelectSet::new()
                .on_recv(&ch1, |_| {})
                .on_recv(&ch2, |_| {})
                .wait_cancellable(None, &cancel);
            assert!(
                matches!(
                    res,
                    SelectResult::Cancelled | SelectResult::AllClosed | SelectResult::Ready(_)
                ),
                "round {round} unexpected {res:?}"
            );
        }
        th.join().expect("join racer");
    }

    done.store(true, Ordering::Release);
    watchdog.join().expect("join watchdog");
}
