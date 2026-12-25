use crate::model::Budget;
pub fn level(b: Budget) -> i32 { if b.spent >= b.limit { 2 } else if b.spent * 10 >= b.limit * 8 { 1 } else { 0 } }
