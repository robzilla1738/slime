use crate::model::Event;
pub fn exposed_len(e: Event) -> i32 { if e.sensitive { 0 } else { e.byte_len.min(e.max_len) } }
