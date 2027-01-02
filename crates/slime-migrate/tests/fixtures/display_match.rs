use core::fmt;

enum Label {
    Empty,
    Width(u16),
    State(bool),
}

impl fmt::Display for Label {
    fn fmt(&self, sink: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => sink.write_str("empty"),
            Self::Width(0) => write!(sink, "unset"),
            Self::Width(n) => write!(sink, "\"{n}\""),
            Self::State(enabled) => match enabled {
                true => write!(sink, "{}", "ready".trim()),
                false => sink.write_str("off"),
            },
        }
    }
}

#[test]
fn alternatives() {
    assert_eq!(Label::Empty.to_string(), "empty");
    assert_eq!(Label::Width(0).to_string(), "unset");
    assert_eq!(Label::Width(42).to_string(), "\"42\"");
    assert_eq!(Label::State(true).to_string(), "ready");
    assert_eq!(Label::State(false).to_string(), "off");
}
