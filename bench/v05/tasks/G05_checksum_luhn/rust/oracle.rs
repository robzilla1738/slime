pub fn luhn_valid(digits: [i32; 8], len: usize) -> bool {
    if len == 0 { return false; }
    let (mut sum, mut dbl) = (0, false);
    for i in (0..len).rev() {
        let d = digits[i];
        if !(0..=9).contains(&d) { return false; }
        sum += if dbl { let v = d * 2; if v > 9 { v - 9 } else { v } } else { d };
        dbl = !dbl;
    }
    sum % 10 == 0
}
