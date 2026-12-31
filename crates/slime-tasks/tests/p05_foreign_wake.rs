//! Integration tests for S04 `TaskPool` <-> `rust_bind` C-ABI wake bridge.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use slime_tasks::{foreign_wake_trampoline, ForeignWakeFn, ScheduleMode, TaskPoll, TaskPool};

#[test]
fn foreign_wake_resumes_parked_task_without_blocking_pool_workers() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 1 }, None);
    let hook = pool.foreign_wake_hook();
    let cb: ForeignWakeFn = hook.callback();
    let ctx_addr = hook.context() as usize;

    let ready_to_wake = Arc::new(AtomicBool::new(false));
    let parked_entered = Arc::new(AtomicBool::new(false));
    let sibling_ran = Arc::new(AtomicBool::new(false));
    let completed = Arc::new(AtomicUsize::new(0));
    let seen_tid = Arc::new(std::sync::Mutex::new(None));

    let mut scope = pool.scope();
    let tid_slot = Arc::clone(&seen_tid);
    let parked_flag = Arc::clone(&parked_entered);
    let wake_flag = Arc::clone(&ready_to_wake);
    let done1 = Arc::clone(&completed);
    let mut step = 0usize;
    scope.spawn(
        0,
        |_| {},
        Box::new(move |frame| {
            if step == 0 {
                step = 1;
                *tid_slot.lock().expect("tid lock") = Some(frame.id.0);
                parked_flag.store(true, Ordering::Release);
                TaskPoll::Pending
            } else {
                assert!(wake_flag.load(Ordering::Acquire));
                done1.fetch_add(1, Ordering::AcqRel);
                TaskPoll::Completed
            }
        }),
    );

    let sib_flag = Arc::clone(&sibling_ran);
    let parked_chk = Arc::clone(&parked_entered);
    let done2 = Arc::clone(&completed);
    scope.spawn(
        0,
        |_| {},
        Box::new(move |_| {
            // On a 1-worker pool, this proves the parked task did not block the OS thread.
            if parked_chk.load(Ordering::Acquire) {
                sib_flag.store(true, Ordering::Release);
                done2.fetch_add(1, Ordering::AcqRel);
                TaskPoll::Completed
            } else {
                TaskPoll::Yielded
            }
        }),
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while !(sibling_ran.load(Ordering::Acquire) && pool.stats().parked == 1)
        && Instant::now() < deadline
    {
        thread::yield_now();
    }
    assert!(
        sibling_ran.load(Ordering::Acquire),
        "sibling task starved on 1-worker pool while foreign task parked"
    );
    assert_eq!(pool.stats().parked, 1);

    let tid = seen_tid
        .lock()
        .expect("tid lock")
        .expect("parked task recorded id");

    let foreign = thread::spawn(move || {
        ready_to_wake.store(true, Ordering::Release);
        cb(ctx_addr as *mut core::ffi::c_void, tid);
    });
    foreign.join().expect("foreign worker join");
    scope.join_all().expect("join_all");

    assert_eq!(completed.load(Ordering::Acquire), 2);
    assert_eq!(pool.stats().parked, 0);
    drop(hook);
}

#[test]
fn dropped_null_and_unknown_tokens_are_safe_noops_and_no_lost_wake() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let hook = pool.foreign_wake_hook();
    let cb = hook.callback();
    let stale_ctx = hook.context() as usize;

    // Null and bogus contexts must never panic.
    foreign_wake_trampoline(std::ptr::null_mut(), 999);
    foreign_wake_trampoline(0xdead_beefusize as *mut core::ffi::c_void, 999);

    // Wake arriving before Poll::Pending must not be lost.
    let mut scope = pool.scope();
    let done = Arc::new(AtomicBool::new(false));
    let done_c = Arc::clone(&done);
    let hook_ctx = hook.context() as usize;
    let mut first = true;
    scope.spawn(
        0,
        |_| {},
        Box::new(move |frame| {
            if first {
                first = false;
                cb(hook_ctx as *mut core::ffi::c_void, frame.id.0);
                TaskPoll::Pending
            } else {
                done_c.store(true, Ordering::Release);
                TaskPoll::Completed
            }
        }),
    );
    let ctx = pool.ctx();
    let hook2 = ctx.foreign_wake_hook();
    assert_ne!(hook.token(), hook2.token());
    scope.join_all().expect("join_all");
    assert!(done.load(Ordering::Acquire));

    // Late wake after hook drop must be a safe no-op.
    drop(hook);
    cb(stale_ctx as *mut core::ffi::c_void, 1);

    // Re-entrant hook registration/drop inside a wake callback must not deadlock.
    let reentrant_done = Arc::new(AtomicBool::new(false));
    let rd = Arc::clone(&reentrant_done);
    let hook3 = slime_tasks::ForeignWakeHook::new(Arc::new(move |_| {
        let _nested = slime_tasks::ForeignWakeHook::new(Arc::new(|_| {}));
        rd.store(true, Ordering::Release);
    }));
    hook3.wake(7);
    assert!(reentrant_done.load(Ordering::Acquire));

    // Panicking WakeFn must be contained instead of unwinding across extern "C".
    let panic_hook = slime_tasks::ForeignWakeHook::new(Arc::new(|_| panic!("wake boom")));
    panic_hook.wake(42);
    drop(panic_hook);

    // Dropping TaskPool before ForeignWakeHook must keep wake a safe no-op.
    let short_pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let dangling_hook = short_pool.foreign_wake_hook();
    drop(short_pool);
    dangling_hook.wake(1);
}
