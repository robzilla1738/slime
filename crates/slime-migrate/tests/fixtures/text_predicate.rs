fn suffix(text: &str) -> usize {
    let at = text
        .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .map_or(0, |i| i + 1);
    at + text.len()
}

fn visit(text: &str) -> usize {
    let mut n = 0usize;
    let found = text.rfind(|c| {
        n += 1;
        c == 'π'
    });
    found.unwrap_or(0) + 10 * n
}

pub fn answer() -> usize {
    suffix("π界_abc") + suffix("") + suffix("ok") + visit("π😀πx") + visit("ab")
}
