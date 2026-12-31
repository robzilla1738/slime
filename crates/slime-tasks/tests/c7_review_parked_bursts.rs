//! Scope accounting across duplicate wakes and successive bursts of mixed-size frames.
use slime_tasks::{ScheduleMode, TaskPoll, TaskPool};

#[test]
fn mixed_frames_drain_between_bursts_with_duplicate_wakes() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let wake = pool.wake_callback();
    for count in [4097, 1023, 4097] {
        let mut scope = pool.scope();
        let mut tasks = Vec::with_capacity(count);
        for i in 0..count {
            let mut resumed = false;
            let id = scope.spawn(
                i % 17,
                |_| {},
                Box::new(move |_| {
                    if std::mem::replace(&mut resumed, true) {
                        TaskPoll::Completed
                    } else {
                        TaskPoll::Pending
                    }
                }),
            );
            assert!(pool.step_specific(id));
            tasks.push(id);
        }
        let parked = pool.stats();
        assert_eq!(
            (parked.parked, parked.live, parked.runnable),
            (count, count, 0)
        );
        for task in tasks.into_iter().rev() {
            wake(task);
            wake(task);
        }
        let ready = pool.stats();
        assert_eq!((ready.ready, ready.parked, ready.live), (count, 0, count));
        scope.join_all().expect("all resumed tasks complete");
        let drained = pool.stats();
        assert_eq!((drained.live, drained.ready, drained.parked), (0, 0, 0));
    }
}
