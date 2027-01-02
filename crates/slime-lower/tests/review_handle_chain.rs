//! Exercise removal at the tail and head of a nonempty handle bucket.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

#[test]
fn retire_chain_in_non_creation_order() {
    support::run_4_backends_i32("handle_chain", r#"
pub fn probe() -> i32 {
    let mut keys = [0u64; 257]
    for i in 0usize..257usize {
        let mut value: Option<u64> = Some(i.to_u64()+17u64)
        keys[i] = Box.publish(mut value)
        if keys[i] == 0u64 { return 1i32 }
    }
    let mut wrong: Option<i64> = None
    if Box.retire(keys[0usize],mut wrong) { return 2i32 }
    let mut occupied: Option<u64> = Some(12u64)
    if Box.lease(keys[256usize],mut occupied) { return 3i32 }
    let mut held: Option<u64> = None
    if !Box.lease(keys[256usize],mut held) { return 4i32 }
    for i in 0usize..256usize {
        let mut out: Option<u64> = None
        if !Box.retire(keys[i],mut out) { return 5i32 }
        let Some(n) = out else { return 6i32 }
        if n != i.to_u64()+17u64 { return 7i32 }
    }
    if Box.restore(keys[0usize],mut held) { return 8i32 }
    if !Box.restore(keys[256usize],mut held) { return 9i32 }
    if !Box.retire(keys[256usize],mut held) { return 10i32 }
    let Some(last) = held else { return 11i32 }
    if last != 273u64 { return 12i32 }
    0i32
}
"#, &[("probe",0)], true);
}
