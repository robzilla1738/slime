use crate::model::Job;
pub fn pick_first(a: Job, b: Job) -> i32 { if a.prio >= b.prio { a.id } else { b.id } }
