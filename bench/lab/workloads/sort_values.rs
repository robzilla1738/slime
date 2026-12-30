// Rust reference for the speed-lab `sort_values` workload.
// Build: rustc --edition=2024 -C opt-level=3 -C overflow-checks=on -C strip=symbols

fn main() {
    let n: u32 = std::env::args()
        .nth(1)
        .expect("first argument is n")
        .parse()
        .expect("n must fit u32");
    let mut values: Vec<u32> = Vec::with_capacity(n as usize);
    let mut state: u32 = 2463534242;
    for _ in 0..n {
        state ^= state.wrapping_shl(13);
        state ^= state.wrapping_shr(17);
        state ^= state.wrapping_shl(5);
        values.push(state);
    }
    values.sort_unstable();
    let mut acc: u32 = 0;
    for value in values {
        acc = acc.wrapping_mul(31).wrapping_add(value);
    }
    println!("{}", (acc & 0x7fffffff) as i32);
}
