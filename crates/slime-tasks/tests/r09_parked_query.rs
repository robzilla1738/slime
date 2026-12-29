//! R09 scheduler support: detect when every unfinished task is parked.

use slime_tasks::{ScheduleMode, TaskPool, TaskPoll};

#[test]
fn parked_query_excludes_the_current_caller() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let mut scope = pool.scope();
    let first = scope.spawn(0, |_| {}, Box::new(|_| TaskPoll::Pending));
    let second = scope.spawn(0, |_| {}, Box::new(|_| TaskPoll::Pending));

    assert!(!pool.all_nonterminal_tasks_parked_except(None));
    assert!(pool.step_specific(first));
    assert!(!pool.all_nonterminal_tasks_parked_except(Some(first)));
    assert!(pool.all_nonterminal_tasks_parked_except(Some(second)));
    assert!(pool.step_specific(second));
    assert!(pool.all_nonterminal_tasks_parked_except(None));
    assert!(pool.all_nonterminal_tasks_parked_except(Some(first)));

    scope.cancel_all();
    scope.join_all().expect("cancel drained");
    assert!(!pool.all_nonterminal_tasks_parked_except(None));
}
