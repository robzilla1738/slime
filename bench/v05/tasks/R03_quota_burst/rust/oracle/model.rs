#[derive(Clone, Copy)] pub struct Quota { pub used: i32, pub base: i32, pub burst: i32, pub cooldown_until: i32 }
