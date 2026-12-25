use crate::model::Quota;
pub fn check(q: Quota, _now: i32) -> bool { q.used < q.base }
