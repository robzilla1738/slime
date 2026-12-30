//! E09 passing control: constructs taken from crates/slime-syntax that the
//! mechanical translator claims to map without hand edits.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatAlign {
    Left,
    Right,
}

impl FormatAlign {
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Left => "<",
            Self::Right => ">",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    pub fn len(self) -> u32 {
        if self.end >= self.start { self.end - self.start } else { 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_roundtrip() {
        assert_eq!(FormatAlign::Left.symbol(), "<");
        let s = Span::new(10, 16);
        assert_eq!(s.len(), 6);
        assert_eq!(Span::new(10, 16), s);
    }
}
