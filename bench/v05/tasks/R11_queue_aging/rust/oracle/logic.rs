use crate::model::Lanes;
pub fn next_lane(l: Lanes) -> i32 { if l.low_len > 0 && l.low_wait >= l.max_wait { 2 } else if l.high_len > 0 { 1 } else if l.low_len > 0 { 2 } else { 0 } }
