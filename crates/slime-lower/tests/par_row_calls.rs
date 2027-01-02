//! Disjoint calls must update the original row, including its owning fields.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

const SOURCE: &str = r#"
struct Row { cells: Vec<u32>, id: u32 }
fn update(mut row: Row) {
    row.cells.push(row.id + 7u32)
}
fn apply(mut rows: [Row]) {
    let n = rows.len()
    par for i in 0usize..n { update(mut rows[i]) }
}
pub fn run() -> i32 {
    let mut data: Vec<Row> = Vec.new()
    for i in 0u32..35u32 { data.push(Row { cells: Vec.new(), id: i }) }
    apply(mut data.as_mut_slice())
    apply(mut data.as_mut_slice())
    for i in 0usize..35usize {
        if data[i].cells.len() != 2usize { return 1i32 }
        if data[i].cells[1usize] != i.to_u32() + 7u32 { return 2i32 }
    }
    0i32
}
"#;

#[test]
fn non_copy_rows() {
    support::run_4_backends_i32("par_row_calls", SOURCE, &[("run", 0)], true);
}

#[test]
fn reject_shared_rows() {
    for body in [
        "update(mut rows[0usize])",
        "update(mut rows[i + 1usize])",
        "let i = 0usize\nupdate(mut rows[i])",
        "update(mut rows[i])\nlet other = rows[0usize].id",
    ] {
        let s = SOURCE.replace("update(mut rows[i])", body);
        let ds = support::check_diags(&s, slime_check::Edition::V05, None, false);
        assert!(support::diag_codes(&ds).iter().any(|c| c == "E0421"), "{body}: {ds:?}");
    }
}
