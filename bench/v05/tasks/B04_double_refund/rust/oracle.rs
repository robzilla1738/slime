#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Payment { pub cents: i32, pub refunded: bool }
pub fn refund(p: Payment) -> Option<Payment> { (!p.refunded).then_some(Payment { refunded: true, ..p }) }
