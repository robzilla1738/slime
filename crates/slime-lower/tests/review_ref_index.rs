//! A field between two index operations borrows a record through a tuple.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

const SOURCE: &str = r#"
struct Card { label: String, counts: [i32; 2] }
pub fn choose() -> i32 {
    let mut cards: Vec<Card> = Vec.new()
    cards.push(Card { label: String.from("alpha"), counts: [4i32, 7i32] })
    cards.push(Card { label: String.from("beta"), counts: [9i32, 2i32] })
    let left = cards.get(0usize).unwrap()
    let right = cards.get(1usize).unwrap()
    let rows = [(8i32, right), (3i32, left)]
    let i = rows[0usize].1.label.len() - 3usize
    let first = rows[i].1.counts[0usize]
    let second = rows[0usize].1.counts[i]
    first * 10i32 + second
}
"#;

#[test]
fn index_tuple_field_then_index_the_borrowed_array() {
    support::run_4_backends_i32("review_ref_index", SOURCE, &[("choose", 42)], false);
}
