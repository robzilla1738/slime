use core::fmt::Display as Text;
use std::fmt;

struct Point {
    x: i32,
    y: i32,
}

impl fmt::Display for Point {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}:{}", self.x, self.y)
    }
}

struct Status {
    active: bool,
}

impl Text for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.active { "ready" } else { "idle" })
    }
}

#[test]
fn display_values() {
    let point = Point { x: 41, y: -7 };
    assert_eq!(point.to_string(), "41:-7");
    let live = Status { active: true };
    let off = Status { active: false };
    assert_eq!(live.to_string(), "ready");
    assert_eq!(off.to_string(), "idle");
    assert_eq!(format!("{} and {live}", point), "41:-7 and ready");
    let borrowed = &off;
    assert_eq!(format!("{label}", label = borrowed), "idle");
}
