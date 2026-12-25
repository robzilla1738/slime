#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bucket { pub tokens: i32, pub cap: i32, pub last_tick: i32, pub rate: i32 }
pub fn bucket_take(b: Bucket, now: i32, cost: i32) -> (Bucket, bool) {
    let dt = (now - b.last_tick).max(0);
    let avail = b.tokens.saturating_add(dt.saturating_mul(b.rate)).min(b.cap);
    let tick = b.last_tick.max(now);
    if avail >= cost { (Bucket { tokens: avail - cost, last_tick: tick, ..b }, true) }
    else { (Bucket { tokens: avail, last_tick: tick, ..b }, false) }
}
