use crate::model::Batch;
pub fn should_flush(b: Batch) -> bool { b.count >= b.max_count }
