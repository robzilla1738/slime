//! Forks must do independent work in the same verified worker ABI as par for.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

const SOURCE: &str = r#"
@copy
struct State { x: u64, y: u64 }
fn advance(mut s: State, by: u64) {
    s.y += s.x
    s.x += by
}
pub fn run_worlds() -> i32 {
    let original = State { x: 11u64, y: 7u64 }
    let offset = 13u64
    let copies = forks(original, 4099u64) |mut w, i| {
        advance(mut w, i + offset)
    }
    if original.x != 11u64 || copies.len() != 4099usize { return 1i32 }
    for j in 0usize..copies.len() {
        if copies[j].x != j.to_u64() + 24u64 || copies[j].y != 18u64 { return 2i32 }
    }
    42i32
}
pub fn run_projection() -> i32 {
    let worlds = forks(State { x: 4u64, y: 7u64 }, 2051u64) |mut w, i| {
        w.y += i
        (w.y * w.x).to_i32()
    }
    let empty = forks(0i32, 0u64) |mut w, i| { w = 11i32 }
    if empty.len() != 0usize { return -1i32 }
    worlds[2050usize] - worlds[0usize]
}
"#;

#[test]
fn map_uses_partitioned_outputs() {
    let mir = support::compile_mir_opts(
        "fork_parallel",
        SOURCE,
        slime_check::PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let maps = mir
        .functions
        .iter()
        .filter(|f| {
            matches!(&f.intrinsic,
        Some(slime_mir::MirIntrinsic::ParForReduce { disjoint_writes: Some(w), .. })
            if w.write_fields.len() == 1)
        })
        .count();
    assert_eq!(maps, 3);
}

#[test]
fn world_and_projection_replay_at_every_position() {
    support::run_4_backends_i32(
        "fork_parallel",
        SOURCE,
        &[("run_worlds", 42), ("run_projection", 8200)],
        true,
    );
}
