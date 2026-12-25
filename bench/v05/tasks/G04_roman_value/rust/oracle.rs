fn sym_val(c: u8) -> i32 {
    match c { b'I' => 1, b'V' => 5, b'X' => 10, b'L' => 50, b'C' => 100, b'D' => 500, b'M' => 1000, _ => -1 }
}
pub fn roman_to_i32(buf: [u8; 8], len: usize) -> i32 {
    let mut total = 0;
    for i in 0..len {
        let cur = sym_val(buf[i]);
        if cur < 0 { return -1; }
        if i + 1 < len && cur < sym_val(buf[i + 1]) { total -= cur; } else { total += cur; }
    }
    total
}
