use crate::model::Quota;
pub fn check(q: Quota, now: i32) -> bool { now >= q.cooldown_until && q.used < q.base + q.burst }
