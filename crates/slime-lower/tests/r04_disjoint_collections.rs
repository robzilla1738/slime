//! Independent R04 review. Compare loans at the same nesting depth, with
//! exactly one field determining whether a write overlaps a live view.

use slime_lower::{compile_to_mir, verify_mir};

fn check_pair(source: &str, disjoint: &str, overlap: &str) {
    for (field, legal) in [(overlap, false), (disjoint, true)] {
        let text = source.replace("FIELD", field);
        let result =
            compile_to_mir("independent_loans", &text).and_then(|mut mir| verify_mir(&mut mir));
        match (result, legal) {
            (Ok(()), true) => {}
            (Err(errors), false)
                if errors.iter().any(|e| {
                    e.code
                        .is_some_and(|c| matches!(c.as_str(), "E0404" | "E_ALIAS_CONFLICT"))
                }) => {}
            (other, _) => panic!("expected legal={legal} for {text}\nreceived {other:?}"),
        }
    }
}

#[test]
fn sibling_sort_while_first_element_remains_borrowed() {
    check_pair(
        r#"
struct Pair { left: Vec<String>, right: Vec<String> }
struct Outer { slots: Pair }
fn work(mut rows: Vec<Outer>) {
    for mut row in rows {
        let hold = row.slots.left.first_mut()
        row.slots.FIELD.sort_by(|a, b| a.len() < b.len())
        let _ = hold
    }
}
"#,
        "right",
        "left",
    );
}

#[test]
fn break_carries_either_field_but_leaves_its_sibling_free() {
    check_pair(
        r#"
struct Labels { title: String, alt: String, note: String }
fn probe(mut row: Labels, first: bool) -> usize {
    let view = loop {
        if first { break row.title.as_str() }
        break row.alt.as_str()
    }
    row.FIELD.push_str("!")
    view.len()
}
"#,
        "note",
        "alt",
    );
}

#[test]
fn nested_sort_inside_get_mut_keeps_outer_row_exclusive() {
    check_pair(
        r#"
struct Row { entries: Vec<String> }
struct Table { first: Vec<Row>, second: Vec<Row> }
fn work(mut table: Table, pos: usize) {
    match table.first.get_mut(pos) {
        Some(mut row) => {
            table.FIELD.clear()
            row.entries.sort_by(|a, b| a.len() < b.len())
        }
        None => {}
    }
}
"#,
        "second",
        "first",
    );
}

#[test]
fn moving_the_outer_collection_conflicts_across_an_index() {
    check_pair(
        r#"
struct Cell { words: Vec<String> }
struct Grid { a: Vec<Cell>, b: Vec<Cell> }
fn use_first(mut g: Grid, i: usize) {
    let chosen = g.a[i].words.first_mut()
    g.FIELD.clear()
    let _ = chosen
}
"#,
        "b",
        "a",
    );
}
