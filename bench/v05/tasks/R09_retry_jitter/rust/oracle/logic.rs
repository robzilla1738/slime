use crate::model::Backoff;
pub fn delay(b: Backoff, attempt: u32, jitter: i32) -> i32 { b.base_ms.saturating_mul(1i32 << attempt.min(20)).min(b.max_ms).saturating_add(jitter.clamp(0, 50)).min(b.max_ms) }
