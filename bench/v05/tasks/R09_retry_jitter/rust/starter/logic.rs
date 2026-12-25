use crate::model::Backoff;
pub fn delay(b: Backoff, attempt: u32, _jitter: i32) -> i32 { b.base_ms * (1 << attempt) }
