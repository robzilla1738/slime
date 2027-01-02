//! Borrowed vector items must remain references through later field and index reads.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

const SOURCE: &str = r#"
pub fn direct() -> i32 {
    let mut items: Vec<String> = Vec.new()
    items.push(String.from("item"))
    let item = items.get(0usize).unwrap()
    item.len().to_i32()
}
pub fn pair() -> i32 {
    let mut items: Vec<String> = Vec.new()
    items.push(String.from("item"))
    let item = items.get(0usize).unwrap()
    let pair = (99i32, item)
    pair.1.len().to_i32()
}
pub fn indexed() -> i32 {
    let mut items: Vec<String> = Vec.new()
    items.push(String.from("item"))
    items.push(String.from("longer"))
    let a = items.get(0usize).unwrap()
    let b = items.get(1usize).unwrap()
    let row = [b,a]
    row[0usize].len().to_i32() * 10i32 + row[1usize].len().to_i32()
}
"#;

#[test]
fn direct_borrow() {
    support::run_4_backends_i32("direct_ref", SOURCE, &[("direct", 4)], false);
}

#[test]
fn projected_borrows() {
    support::run_4_backends_i32("aggregate_refs", SOURCE, &[("pair", 4), ("indexed", 64)], false);
}
