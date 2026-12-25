use crate::model::Samples;
pub fn trimmed_mean(s: Samples) -> i32 { if s.len < 3 { return -1; } let sl = &s.xs[..s.len]; (sl.iter().sum::<i32>() - sl.iter().min().unwrap() - sl.iter().max().unwrap()) / (s.len as i32 - 2) }
