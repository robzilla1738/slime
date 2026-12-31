//! Blind adversarial review tests for `ForeignWakeHook` (PR #195).

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use slime_tasks::{foreign_wake_trampoline, ForeignWakeHook, ScheduleMode, TaskPoll, TaskPool};

#[test]
fn concurrent_create_wake_and_drop_has_unique_tokens_and_no_deadlock() {
    let seen = Arc::new(Mutex::new(BTreeSet::new()));
    let live_count = Arc::new(AtomicUsize::new(0));
    let mut threads = Vec::new();

    for t in 0..8usize {
        let seen_c = Arc::clone(&seen);
        let live_c = Arc::clone(&live_count);
        threads.push(thread::spawn(move || {
            let mut local = Vec::new();
            for i in 0..64usize {
                let hits = Arc::new(AtomicUsize::new(0));
                let hits_c = Arc::clone(&hits);
                let hook = ForeignWakeHook::new(Arc::new(move |_| {
                    hits_c.fetch_add(1, Ordering::Relaxed);
                }));
                let tok = hook.token();
                assert_ne!(tok, 0);
                assert!(
                    seen_c.lock().expect("seen lock").insert(tok),
                    "token {tok} reused across hooks"
                );
                let cb = hook.callback();
                let ctx = hook.context() as usize;
                let waker = thread::spawn(move || {
                    for id in 0..10u64 {
                        cb(ctx as *mut c_void, id);
                    }
                });
                if (t + i) % 2 == 0 {
                    // Drop while foreign thread is concurrently invoking the trampoline.
                    drop(hook);
                    waker.join().expect("waker join");
                    cb(ctx as *mut c_void, 42);
                } else {
                    waker.join().expect("waker join");
                    assert_eq!(hits.load(Ordering::Relaxed), 10);
                    local.push(hook);
                }
                live_c.fetch_add(1, Ordering::Relaxed);
            }
            drop(local);
        }));
    }
    for th in threads {
        th.join().expect("worker join");
    }
    assert_eq!(live_count.load(Ordering::Relaxed), 8 * 64);
}

#[test]
fn self_drop_inside_wake_and_pool_drop_before_hook_drop_are_safe() {
    let slot: Arc<Mutex<Option<ForeignWakeHook>>> = Arc::new(Mutex::new(None));
    let fired = Arc::new(AtomicBool::new(false));
    let slot_c = Arc::clone(&slot);
    let fired_c = Arc::clone(&fired);
    let hook = ForeignWakeHook::new(Arc::new(move |_| {
        // Lock must already be released so dropping the hook inside its own wake cannot deadlock.
        let taken = slot_c.lock().expect("slot lock").take();
        drop(taken);
        fired_c.store(true, Ordering::Release);
    }));
    let cb = hook.callback();
    let stale_ctx = hook.context() as usize;
    *slot.lock().expect("slot lock") = Some(hook);
    cb(stale_ctx as *mut c_void, 1);
    assert!(fired.load(Ordering::Acquire));
    // Token must now be unregistered.
    fired.store(false, Ordering::Release);
    cb(stale_ctx as *mut c_void, 1);
    assert!(!fired.load(Ordering::Acquire));

    // Task dropping after owning a ForeignWakeHook unregisters cleanly; pool dropping
    // before hook drops must also remain a safe no-op.
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let pool_hook = pool.foreign_wake_hook();
    let task_hook = pool.foreign_wake_hook();
    let task_stale_ctx = task_hook.context() as usize;
    let mut scope = pool.scope();
    let mut owned = Some(task_hook);
    scope.spawn(
        0,
        |_| {},
        Box::new(move |_| {
            let _ = owned.take();
            TaskPoll::Completed
        }),
    );
    scope.join_all().expect("join_all");
    foreign_wake_trampoline(task_stale_ctx as *mut c_void, 1);

    drop(pool);
    pool_hook.wake(1);
    pool_hook.wake(u64::MAX);
}
