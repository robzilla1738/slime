pub fn in_window(ts: i32, start: i32, end: i32) -> bool { (start..=end).contains(&ts) }
