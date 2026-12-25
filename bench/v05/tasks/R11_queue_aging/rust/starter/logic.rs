use crate::model::Lanes;
pub fn next_lane(l: Lanes) -> i32 { if l.high_len > 0 { 1 } else if l.low_len > 0 { 2 } else { 0 } }
