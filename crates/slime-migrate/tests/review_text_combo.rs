pub fn checksum() -> i32 {
    let text = "é7:abc";
    let first = text.chars().next().map_or(0i32, |ch| if ch.is_ascii_digit() { 1 } else { 2 });
    let offset = text.rfind(':').map_or(0usize, |at| at);
    let head = text.split(':').next().map_or("", |part| part);
    if first == 2 && offset == 3 && head == "é7" { 0 } else { 1 }
}

pub fn main() { assert_eq!(checksum(), 0); }
