//! Go strings are byte sequences. Decode invalid input as RuneError with
//! width one. A valid encoding of RuneError has its normal three-byte width.

pub(super) const DECODE: &str = "
fn _go_first(b: [u8]) -> (i32, i64) {
    let n = b.len()
    if n == 0usize { return (65533i32, 0i64) }
    let h = b[0usize]
    if h < 128u8 { return (h.to_i32(), 1i64) }
    if h < 194u8 || h > 244u8 { return (65533i32, 1i64) }
    let width = if h < 224u8 { 2usize } else if h < 240u8 { 3usize } else { 4usize }
    if n < width { return (65533i32, 1i64) }
    let second = b[1usize]
    if (h == 224u8 && second < 160u8) || (h == 237u8 && second > 159u8)
        || (h == 240u8 && second < 144u8) || (h == 244u8 && second > 143u8) {
        return (65533i32, 1i64)
    }
    let mut scalar = h.to_i32() & 127i32.wrapping_shr(width.to_u32())
    for i in 1usize..width {
        let c = b[i]
        if c < 128u8 || c > 191u8 { return (65533i32, 1i64) }
        scalar = scalar * 64i32 + (c.to_i32() & 63i32)
    }
    (scalar, width.to_i64())
}

fn _go_last(b: [u8]) -> (i32, i64) {
    let n = b.len()
    if n == 0usize { return (65533i32, 0i64) }
    let mut i = n - 1usize
    if b[i] < 128u8 { return (b[i].to_i32(), 1i64) }
    while i > 0usize && n - i < 4usize && (b[i] & 192u8) == 128u8 { i -= 1usize }
    let (cp, width) = _go_first(b[i..n])
    if width.to_usize() != n - i { return (65533i32, 1i64) }
    (cp, width)
}
";

pub(super) const ENCODE: &str = "
fn _go_rune(r: i32) -> String {
    let mut out = String.with_capacity(4usize)
    let valid = r >= 0i32 && r <= 1114111i32 && (r < 55296i32 || r > 57343i32)
    let _ = out.push_scalar(if valid { r.to_u32() } else { 65533u32 })
    out
}

fn _go_encode(mut b: [u8], r: i32) -> i64 {
    let text = _go_rune(r)
    let bytes = text.as_bytes()
    for i in 0usize..bytes.len() { b[i] = bytes[i] }
    bytes.len().to_i64()
}
";
