pub fn next_failures(failures: i32, ok: bool) -> i32 { if ok { 0 } else { failures + 1 } }
