use crate::model::Order;
pub fn total(o: Order) -> i32 { let tax = if o.exempt { 0 } else { (o.subtotal * o.tax_pct) / 100 }; let ship = if o.subtotal >= 5000 { 0 } else { 500 }; o.subtotal + tax + ship }
