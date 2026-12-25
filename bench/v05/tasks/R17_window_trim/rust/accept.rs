#[test] fn t() { assert_eq!(logic::trimmed_mean(model::Samples { xs: [1, 10, 12, 14, 1000], len: 5 }), 12); assert_eq!(logic::trimmed_mean(model::Samples { xs: [1, 2, 0, 0, 0], len: 2 }), -1); }
