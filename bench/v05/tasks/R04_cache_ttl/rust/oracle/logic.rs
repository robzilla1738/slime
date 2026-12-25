use crate::model::Entry;
pub fn lookup(e: Entry, key: i32, now: i32) -> Option<i32> { (e.key == key && (e.expires_at == 0 || now < e.expires_at)).then_some(e.val) }
