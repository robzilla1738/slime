use crate::model::Order;
pub fn total(o: Order) -> i32 { o.subtotal + (o.subtotal * o.tax_pct) / 100 + 500 }
