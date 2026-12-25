#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpanStats { pub overlap: i32, pub merged_len: i32 }
pub fn compare_spans(a0: i32, a1: i32, b0: i32, b1: i32) -> SpanStats {
    let ov = (a1.min(b1) - a0.max(b0)).max(0);
    let merged_len = if ov > 0 { a1.max(b1) - a0.min(b0) } else { (a1 - a0) + (b1 - b0) };
    SpanStats { overlap: ov, merged_len }
}
