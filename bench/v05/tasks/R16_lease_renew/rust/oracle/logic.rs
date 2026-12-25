use crate::model::Lease;
pub fn renew(l: Lease, tok: i64, now: i64, ttl: i64) -> Option<Lease> { (tok > l.token && now <= l.expires_at + l.grace).then_some(Lease { token: tok, expires_at: now + ttl, ..l }) }
