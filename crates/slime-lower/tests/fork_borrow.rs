//! A read-only input window may be shared while each fork owns a disjoint result.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

const SOURCE: &str = r#"
fn read_rates(prices: [u32], n: u64) -> i32 {
    let runs = forks(19u32, n) |mut w, i| {
        w += prices[(i % 5u64).to_usize()]
    }
    for j in 0usize..runs.len() {
        if runs[j] != 19u32 + prices[j % 5usize] { return 1i32 }
    }
    0i32
}
pub fn replay_rates() -> i32 {
    let mut rates = [77u32, 4u32, 9u32, 14u32, 88u32, 120u32, 33u32]
    if read_rates(rates[1usize..6usize], 4101u64) != 0i32 { return 2i32 }
    rates[3usize] = 37u32
    read_rates(rates[1usize..6usize], 0u64)
}
pub fn replay_schedule() -> i32 {
    let mut slots: Vec<u64> = Vec.new()
    slots.push(17u64)
    slots.push(31u64)
    let view = slots[..]
    let result = forks(77u64, 4097u64) |mut w, i| {
        (w + view[(i % 2u64).to_usize()] + i).to_i32()
    }
    slots.push(20u64)
    result[4096usize] - result[1usize]
}
"#;

#[test]
fn map_uses_read_only_inputs() {
    let mir = support::compile_mir_opts(
        "fork_borrow",
        SOURCE,
        slime_check::PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let maps = mir.functions.iter().filter(|f| matches!(&f.intrinsic,
        Some(slime_mir::MirIntrinsic::ParForReduce { disjoint_writes: Some(w), .. })
            if w.write_fields.len() == 1)).count();
    assert_eq!(maps, 2);
}

#[test]
fn every_index_sees_original_rates() {
    support::run_4_backends_i32(
        "fork_borrow",
        SOURCE,
        &[("replay_rates", 0), ("replay_schedule", 4081)],
        true,
    );
}
