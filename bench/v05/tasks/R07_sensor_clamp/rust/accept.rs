#[test] fn t() { let f = model::Filter { prev: 100, deadband: 2, max_step: 10 }; assert_eq!(logic::step(f, 101), 100); assert_eq!(logic::step(f, 150), 110); assert_eq!(logic::step(f, 60), 90); }
