use crate::model::Budget;
pub fn level(b: Budget) -> i32 { if b.spent >= b.limit { 2 } else { 0 } }
