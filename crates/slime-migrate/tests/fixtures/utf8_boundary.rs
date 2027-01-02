fn __migrate_utf8_boundary() -> usize {
    7
}

fn check(text: &str, marker: char) -> usize {
    let mut count = 0usize;
    let mut at = 0usize;
    while at <= text.len() + 1 {
        if text.is_char_boundary(at) {
            count += 1;
        }
        at += 1;
    }
    count * 10 + text.rfind(marker).unwrap_or(0)
}

pub fn answer() -> usize {
    let mixed = "π界😀π";
    let owned = mixed.to_string();
    if !owned.is_char_boundary(5)
        || owned.is_char_boundary(6)
        || mixed.rfind("π界").unwrap_or(9) != 0
        || mixed.rfind("").unwrap_or(0) != mixed.len()
        || mixed.rfind("missing").is_some()
        || "ababab".rfind("abab").unwrap_or(0) != 2
    {
        return 0;
    }
    check(mixed, 'π') + check("", 'x') + check("}", '}') + __migrate_utf8_boundary()
}
