use crate::model::Account;
pub fn transfer(a: Account, amt: i64, _fee_bps: i64) -> Option<Account> { if amt < 0 || a.balance < amt { return None; } Some(Account { balance: a.balance - amt, ..a }) }
