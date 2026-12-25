use crate::model::Stock;
pub fn reserve(s: Stock, qty: i32) -> Option<Stock> { (s.on_hand >= qty).then_some(Stock { reserved: s.reserved + qty, ..s }) }
