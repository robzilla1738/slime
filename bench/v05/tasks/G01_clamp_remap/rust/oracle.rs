pub fn clamp_i32(x: i32, lo: i32, hi: i32) -> i32 {
    x.clamp(lo, hi)
}
pub fn remap_i32(x: i32, in_lo: i32, in_hi: i32, out_lo: i32, out_hi: i32) -> i32 {
    let cx = clamp_i32(x, in_lo, in_hi);
    let den = (in_hi - in_lo) as i64;
    if den == 0 { return out_lo; }
    out_lo + (((cx - in_lo) as i64 * (out_hi - out_lo) as i64) / den) as i32
}
