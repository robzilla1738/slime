use crate::model::Stock;
pub fn reserve(s: Stock, qty: i32) -> Option<Stock> { (qty >= 0 && s.on_hand - s.reserved >= qty).then_some(Stock { reserved: s.reserved + qty, ..s }) }
