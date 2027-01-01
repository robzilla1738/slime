fn fallback(count: &mut i32) -> bool {
    *count += 1;
    false
}

fn code(text: &str) -> i32 {
    let mut count = 0i32;
    let first = text
        .chars()
        .next()
        .map_or(fallback(&mut count), |ch: char| ch.is_ascii_digit());
    let byte = text
        .bytes()
        .next()
        .map_or(fallback(&mut count), |b| b.is_ascii_digit());
    let part = text
        .split('/')
        .next()
        .map_or(fallback(&mut count), |s: &str| s.contains('π'));
    if first && byte && part {
        count + 30
    } else {
        count
    }
}

pub fn answer() -> i32 {
    code("2π/") + code("") + code("π7/") + code("3/π")
}
