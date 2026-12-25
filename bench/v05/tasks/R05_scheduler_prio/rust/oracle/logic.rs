use crate::model::Job;
pub fn pick_first(a: Job, b: Job) -> i32 { let (sa, sb) = (a.prio + a.age / 10, b.prio + b.age / 10); if sa != sb { if sa > sb { a.id } else { b.id } } else { a.id.min(b.id) } }
