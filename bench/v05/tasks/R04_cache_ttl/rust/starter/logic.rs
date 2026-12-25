use crate::model::Entry;
pub fn lookup(e: Entry, key: i32, _now: i32) -> Option<i32> { (e.key == key).then_some(e.val) }
