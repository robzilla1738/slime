#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Lease { pub token: i64, pub expires_at: i64, pub grace: i64 }
