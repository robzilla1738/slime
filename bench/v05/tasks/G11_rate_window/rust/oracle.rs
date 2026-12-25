#[derive(Clone, Copy)]
pub struct Window { pub start: i32, pub size: i32, pub used: i32, pub limit: i32 }
pub fn allow_hit(w: Window, now: i32) -> (Window, bool) {
    let cur = if now - w.start >= w.size { Window { start: now, used: 0, ..w } } else { w };
    if cur.used < cur.limit { (Window { used: cur.used + 1, ..cur }, true) } else { (cur, false) }
}
