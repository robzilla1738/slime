#[test] fn t() { assert_eq!(refund(Payment { cents: 500, refunded: true }), None); assert_eq!(refund(Payment { cents: 500, refunded: false }), Some(Payment { cents: 500, refunded: true })); }
