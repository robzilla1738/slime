#[derive(Clone, Copy)]
pub struct Pt { pub x: i32, pub y: i32 }
pub fn manhattan(a: Pt, b: Pt) -> i32 { (a.x - b.x).abs() + (a.y - b.y).abs() }
pub fn bbox_perimeter(pts: [Pt; 4], len: usize) -> i32 {
    if len == 0 { return 0; }
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (pts[0].x, pts[0].x, pts[0].y, pts[0].y);
    for p in &pts[1..len] {
        min_x = min_x.min(p.x); max_x = max_x.max(p.x);
        min_y = min_y.min(p.y); max_y = max_y.max(p.y);
    }
    2 * ((max_x - min_x) + (max_y - min_y))
}
