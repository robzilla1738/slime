//! A lane must preserve byte stride on a packed vector window.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

#[test]
fn packed_input() {
    let source = r#"
pub fn packed() -> i32 {
    let mut weights: Vec<u8> = Vec.new()
    for j in 0usize..128usize { weights.push(j.to_u8()) }
    let sample = weights[7usize..21usize]
    let runs = forks(0u32, 4100u64) |mut w, i| {
        w += sample[(i % 14u64).to_usize()].to_u32()
    }
    for k in 0usize..runs.len() {
        if runs[k] != (k % 14usize).to_u32() + 7u32 { return 0i32 }
    }
    1i32
}
"#;
    support::run_4_backends_i32("packed", source, &[("packed", 1)], true);
}
