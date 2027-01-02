fn marked(text: &str) -> bool {
    let Some(text) = text.strip_prefix('<') else {
        return false;
    };
    text.ends_with('>')
        && text.strip_prefix('[').and_then(|s| s.find('π')).is_some()
        && text
            .strip_suffix('>')
            .map(|s| s.contains(']'))
            .unwrap_or(false)
}

pub fn answer() -> i32 {
    if marked("<[π]>") && !marked("<[π>") && !marked("<[x]>") && !marked("[π]>") {
        42
    } else {
        0
    }
}
