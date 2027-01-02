//! Rust oracle confirming Display match arms ignore enum declaration order.
use std::fmt;

/// Three-way direction used to test Display arm ordering.
pub enum Direction {
    /// Left variant.
    Left,
    /// Right variant.
    Right,
    /// Center variant.
    Center,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Right => f.write_str("right"),
            Self::Center => f.write_str("middle"),
            Self::Left => f.write_str("left"),
        }
    }
}
#[test]
fn declaration_order_is_not_match_order() {
    assert_eq!(Direction::Left.to_string(), "left");
    assert_eq!(Direction::Center.to_string(), "middle");
    assert_eq!(Direction::Right.to_string(), "right");
}
