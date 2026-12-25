#[test] fn t() { let b = model::Backoff { base_ms: 100, max_ms: 1000 }; assert_eq!(logic::delay(b, 2, 25), 425); assert_eq!(logic::delay(b, 25, 50), 1000); }
