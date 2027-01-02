//! Field projection through a reference nested in a tuple and indexed array.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

const SOURCE: &str = r#"
struct Cell { label: String, samples: [(i32, i32); 2] }
pub fn inspect() -> i32 {
    let mut cells: Vec<Cell> = Vec.new()
    cells.push(Cell { label: String.from("first"), samples: [(2i32, 3i32), (4i32, 5i32)] })
    cells.push(Cell { label: String.from("last"), samples: [(6i32, 7i32), (8i32, 9i32)] })
    let tail = cells.get(1usize).unwrap()
    let head = cells.get(0usize).unwrap()
    let rows = (0i32, [tail, head])
    rows.1[1usize].samples[0usize].1 * 10i32 + rows.1[0usize].label.len().to_i32()
}
"#;

#[test]
fn local_field() {
    let s = SOURCE.replace("rows.1[1usize]", "head").replace("rows.1[0usize]", "tail");
    support::run_4_backends_i32("local_field", &s, &[("inspect", 34)], false);
}

#[test]
fn nested_field() {
    support::run_4_backends_i32("nested_field", SOURCE, &[("inspect", 34)], false);
}
