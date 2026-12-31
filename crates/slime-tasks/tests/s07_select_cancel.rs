//! Regression and stress tests for `SelectCancelToken`, `select_recv_cancellable`,
//! and `SelectSet::wait_cancellable` (immediate wake of untimed parked selects).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use slime_tasks::{
    select_recv_cancellable, Chan, SelectCancelToken, SelectOutcome, SelectResult, SelectSet,
    SendOwnedResult,
};

#[test]
fn untimed_select_recv_cancellable_wakes_immediately() {
    let ch1: Arc<Chan<u64>> = Chan::new(4, "c1").expect("chan c1");
    let ch2: Arc<Chan<u64>> = Chan::new(4, "c2").expect("chan c2");
    let cancel = SelectCancelToken::new();
    let cancel_bg = Arc::clone(&cancel);
    let start = Instant::now();
    let th = thread::spawn(move || {
        thread::sleep(Duration::from_millis(25));
        cancel_bg.cancel();
    });
    let out = select_recv_cancellable(&[ch1, ch2], None, &cancel);
    let elapsed = start.elapsed();
    th.join().expect("join canceller");
    assert_eq!(out, SelectOutcome::Cancelled);
    assert!(
        elapsed < Duration::from_secs(2),
        "untimed select did not wake promptly: {elapsed:?}"
    );
}

#[test]
fn untimed_select_set_cancellable_wakes_and_detaches_on_panic() {
    let a: Arc<Chan<u64>> = Chan::new(2, "a").expect("chan a");
    let b: Arc<Chan<String>> = Chan::new(2, "b").expect("chan b");
    let cancel = SelectCancelToken::new();
    let cancel_bg = Arc::clone(&cancel);
    let start = Instant::now();
    let th = thread::spawn(move || {
        thread::sleep(Duration::from_millis(25));
        cancel_bg.cancel();
    });
    let res = SelectSet::new()
        .on_recv(&a, |_| {})
        .on_recv(&b, |_| {})
        .wait_cancellable(None, &cancel);
    th.join().expect("join canceller");
    assert_eq!(res, SelectResult::Cancelled);
    assert!(start.elapsed() < Duration::from_secs(2));

    // Pre-cancelled token returns immediately without parking.
    let res2 = SelectSet::new()
        .on_recv(&a, |_| {})
        .wait_cancellable(None, &cancel);
    assert_eq!(res2, SelectResult::Cancelled);

    // Panic inside on_item detaches waiter cleanly so subsequent cancel/send does not panic.
    let cancel2 = SelectCancelToken::new();
    assert!(matches!(a.try_send_owned(7), SendOwnedResult::Ok));
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = SelectSet::new()
            .on_recv(&a, |_| panic!("boom"))
            .wait_cancellable(None, &cancel2);
    }));
    assert!(panicked.is_err());
    cancel2.cancel();
}

#[test]
fn select_cancel_vs_send_race_never_hangs_or_loses_wake() {
    for round in 0..150u64 {
        let ch: Arc<Chan<u64>> = Chan::new(1, "race").expect("chan race");
        let cancel = SelectCancelToken::new();
        let started = Arc::new(AtomicBool::new(false));
        let ch_bg = Arc::clone(&ch);
        let cancel_bg = Arc::clone(&cancel);
        let started_bg = Arc::clone(&started);
        let th = thread::spawn(move || {
            while !started_bg.load(Ordering::Acquire) {
                std::hint::spin_loop();
            }
            if round % 2 == 0 {
                cancel_bg.cancel();
            } else {
                let _ = ch_bg.try_send_owned(round);
                cancel_bg.cancel();
            }
        });
        started.store(true, Ordering::Release);
        let out = select_recv_cancellable(&[ch], None, &cancel);
        th.join().expect("join racer");
        assert!(matches!(
            out,
            SelectOutcome::Cancelled | SelectOutcome::Ready(0, _)
        ));
    }
}
