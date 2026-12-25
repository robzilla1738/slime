#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RleStats { pub runs: i32, pub max_run: i32 }
pub fn rle_stats(xs: [i32; 8], len: usize) -> RleStats {
    if len == 0 { return RleStats { runs: 0, max_run: 0 }; }
    let (mut runs, mut cur, mut best) = (1, 1, 1);
    for i in 1..len {
        if xs[i] == xs[i - 1] { cur += 1; if cur > best { best = cur; } }
        else { runs += 1; cur = 1; }
    }
    RleStats { runs, max_run: best }
}
