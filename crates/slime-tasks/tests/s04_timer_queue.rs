//! Ensure deadline order, cancellation and the boundary of one firing batch.
use slime_tasks::{ScheduleMode, TaskPool};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[test]
fn deadlines_match_an_ordered_reference_after_arbitrary_cancellation() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let hooks = pool.timer_hooks();
    let fired = Arc::new(Mutex::new(Vec::new()));
    let mut expected = BTreeMap::new();
    let mut live = Vec::new();
    for round in 0..8u64 {
        for n in 0..1000u64 {
            let token = round * 1000 + n;
            let deadline = round * 5 + (n * 37) % 101;
            let output = Arc::clone(&fired);
            let id = (hooks.register)(
                deadline,
                Arc::new(move |now| {
                    output.lock().expect("output").push((token, now));
                }),
            );
            expected.insert((deadline, id), token);
            live.push((deadline, id));
        }
        for &(deadline, id) in live.iter().skip(round as usize).step_by(3) {
            (hooks.cancel)(id);
            (hooks.cancel)(id);
            expected.remove(&(deadline, id));
        }
        let now = if round == 7 { u64::MAX } else { round * 5 };
        let mut due = Vec::new();
        while expected
            .first_key_value()
            .is_some_and(|(&(deadline, _), _)| deadline <= now)
        {
            let (_, token) = expected.pop_first().expect("due");
            due.push((token, now));
        }
        assert_eq!(pool.fire_expired_timers(now), due.len());
        let mut actual = fired.lock().expect("fired");
        assert_eq!(*actual, due);
        actual.clear();
    }
    assert_eq!(pool.fire_expired_timers(u64::MAX), 0);
}

#[test]
fn callback_can_schedule_an_immediate_followup_outside_the_lock() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let hooks = pool.timer_hooks();
    let register = Arc::clone(&hooks.register);
    (hooks.register)(
        10,
        Arc::new(move |now| {
            assert_eq!(now, 11);
            register(0, Arc::new(|next| assert_eq!(next, 12)));
        }),
    );
    assert_eq!(pool.fire_expired_timers(11), 1);
    assert_eq!(pool.fire_expired_timers(12), 1);
    assert_eq!(pool.fire_expired_timers(13), 0);
}
