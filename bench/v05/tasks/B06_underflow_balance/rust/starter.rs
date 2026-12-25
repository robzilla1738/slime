pub fn debit(bal: i32, amt: i32) -> Option<i32> { (bal > amt).then_some(bal - amt) }
