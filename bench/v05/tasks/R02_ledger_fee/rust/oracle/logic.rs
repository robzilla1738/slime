use crate::model::Account;
pub fn transfer(a: Account, amt: i64, fee_bps: i64) -> Option<Account> { let total = amt + (amt * fee_bps) / 10_000; if amt < 0 || a.balance - total < a.min_balance { return None; } Some(Account { balance: a.balance - total, ..a }) }
