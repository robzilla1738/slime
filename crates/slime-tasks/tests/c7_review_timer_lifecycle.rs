//! Exercise callback ownership through the public deterministic timer hooks.

use slime_tasks::{ScheduleMode, TaskPool, TimerHooks};
use std::sync::{mpsc, Arc};
use std::time::Duration;

struct OnDrop(TimerHooks, mpsc::Sender<u64>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        let out = self.1.clone();
        (self.0.register)(
            9,
            Arc::new(move |now| out.send(now).expect("live observer")),
        );
    }
}

#[test]
fn cancelling_a_buried_deadline_allows_its_last_owner_to_reenter_the_queue() {
    let (done, finished) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let pool = TaskPool::new(ScheduleMode::Deterministic, None);
        let timers = pool.timer_hooks();
        let (out, seen) = mpsc::channel();
        (timers.register)(10, Arc::new(|now| assert_eq!(now, 10)));
        let owner = Arc::new(OnDrop(timers.clone(), out));
        let probe = Arc::downgrade(&owner);
        let id = (timers.register)(
            u64::MAX,
            Arc::new(move |_| {
                let _held = &owner;
                panic!("cancelled deadline fired");
            }),
        );
        assert!(probe.upgrade().is_some());
        (timers.cancel)(id);
        assert!(probe.upgrade().is_none());
        (timers.cancel)(id);
        assert_eq!(pool.fire_expired_timers(8), 0);
        assert_eq!(pool.fire_expired_timers(9), 1);
        assert_eq!(seen.try_recv(), Ok(9));
        assert_eq!(pool.fire_expired_timers(10), 1);
        assert_eq!(pool.fire_expired_timers(u64::MAX), 0);
        done.send(()).expect("live test");
    });
    finished
        .recv_timeout(Duration::from_secs(5))
        .expect("cancel released the queue before drop");
    worker.join().expect("callback cleanup thread");
}

#[test]
fn callback_replaces_a_later_timer_without_reordering_the_due_batch() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let timers = pool.timer_hooks();
    let (events, seen) = mpsc::channel();
    let later = (timers.register)(21, Arc::new(|_| panic!("cancelled timer fired")));
    let nested = timers.clone();
    let output = events.clone();
    (timers.register)(
        20,
        Arc::new(move |now| {
            output.send(('a', now)).expect("first callback");
            (nested.cancel)(later);
            let out = output.clone();
            (nested.register)(
                now,
                Arc::new(move |at| out.send(('d', at)).expect("nested callback")),
            );
        }),
    );
    for (deadline, name) in [(20, 'b'), (0, 'z'), (20, 'c')] {
        let out = events.clone();
        (timers.register)(
            deadline,
            Arc::new(move |at| out.send((name, at)).expect("peer callback")),
        );
    }
    assert_eq!(pool.fire_expired_timers(19), 1);
    assert_eq!(pool.fire_expired_timers(20), 3);
    assert_eq!(pool.fire_expired_timers(20), 1);
    assert_eq!(pool.fire_expired_timers(21), 0);
    assert_eq!(
        seen.try_iter().collect::<Vec<_>>(),
        [('z', 19), ('a', 20), ('b', 20), ('c', 20), ('d', 20)]
    );
}
