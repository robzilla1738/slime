use crate::model::CartLine;
pub fn line_total(l: CartLine) -> i32 { l.unit_cents * l.qty }
