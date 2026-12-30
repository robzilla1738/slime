// Rust reference for the speed-lab `unique_filter` workload.
// Build: rustc --edition=2024 -C opt-level=3 -C overflow-checks=on -C strip=symbols

use std::collections::HashSet;

fn main() {
    let n: u32 = std::env::args()
        .nth(1)
        .expect("first argument is n")
        .parse()
        .expect("n must fit u32");
    let mut seen: HashSet<u32> = HashSet::with_capacity(n as usize);
    let mut state: u32 = 2463534242;
    let mut inserted: u32 = 0;
    let mut acc: u32 = 0;
    for _ in 0..n {
        for _ in 0..400 {
            state ^= state.wrapping_shl(13);
            state ^= state.wrapping_shr(17);
            state ^= state.wrapping_shl(5);
        }
        if seen.insert(state) {
            inserted = inserted.wrapping_add(1);
            acc = acc.wrapping_mul(31).wrapping_add(state);
        }
    }
    let out = (inserted & 0xFFFF) ^ ((acc & 0x7FFF) << 16);
    println!("{}", out as i32);
}
