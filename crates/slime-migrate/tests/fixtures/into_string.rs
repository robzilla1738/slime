pub fn wrap(message: impl Into<String>) -> String {
    message.into()
}

pub fn combine(left: impl std::convert::Into<String>, right: impl Into<String>) -> String {
    let mut output: String = left.into();
    let tail: String = right.into();
    output.push_str(tail.as_str());
    output
}

pub struct Note {
    pub text: String,
}

impl Note {
    pub fn replace(&mut self, value: impl Into<String>) {
        self.text = value.into();
    }
}

#[test]
fn values() {
    let owned = String::from("🍍");
    let head = wrap("area");
    let mixed = combine(head, 'λ');
    assert_eq!(mixed.as_str(), "areaλ");
    assert_eq!(wrap(owned).as_str(), "🍍");
    let mut note = Note {
        text: String::from("old"),
    };
    note.replace("fresh");
    assert_eq!(note.text.as_str(), "fresh");
}
