use crate::model::Samples;
pub fn trimmed_mean(s: Samples) -> i32 { s.xs[..s.len].iter().sum::<i32>() / s.len as i32 }
