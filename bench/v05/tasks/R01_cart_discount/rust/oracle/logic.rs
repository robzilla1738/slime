use crate::model::CartLine;
pub fn line_total(l: CartLine) -> i32 { let g = l.unit_cents * l.qty; if l.qty >= 10 { g - (g / 10).min(500) } else { g } }
