fn start(text: &str, delimiter: &str) -> usize {
    text.split(delimiter).next().unwrap_or("missing").len()
}

pub fn answer() -> usize {
    let text = "πx/y";
    let first = text.chars().next();
    if first != Some('π') || "".chars().next().is_some() || text.bytes().next() != Some(207u8) {
        return 0;
    }
    start(text, "/")
        + start(text, "x")
        + start(text, "")
        + start("", "!")
        + start(text, "_")
        + text.split('π').next().unwrap_or("missing").len()
}
