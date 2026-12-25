#[test] fn t() { assert!(!logic::allowed(model::Policy { allow_mask: 7, deny_mask: 2 }, 3)); assert!(logic::allowed(model::Policy { allow_mask: 7, deny_mask: 2 }, 5)); }
