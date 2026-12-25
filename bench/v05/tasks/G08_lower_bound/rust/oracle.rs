pub fn lower_bound(xs: [i32; 8], len: usize, target: i32) -> usize {
    let (mut lo, mut hi) = (0usize, len);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if xs[mid] < target { lo = mid + 1; } else { hi = mid; }
    }
    lo
}
