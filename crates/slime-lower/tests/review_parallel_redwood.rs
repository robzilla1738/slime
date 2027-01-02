//! Each call receives the right row even when the parallel range starts after a sentinel.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

use slime_check::Edition;

const SOURCE: &str = r#"
struct Entry { stamp: usize, value: i32 }
fn update(mut row: Entry, index: usize, delta: i32) {
    row.stamp = index
    row.value += delta
}
pub fn mutate_interior_rows() -> i32 {
    let mut rows: Vec<Entry> = Vec.new()
    let mut offsets: Vec<i32> = Vec.new()
    for i in 0usize..1033usize {
        rows.push(Entry { stamp: 0usize, value: -6i32 })
        offsets.push(i.to_i32() * 2i32)
    }
    let deltas = offsets.as_slice()
    par for i in 2usize..1032usize {
        update(mut rows[i], i, deltas[1032usize - i])
    }
    for i in 0usize..1033usize {
        if i < 2usize || i == 1032usize {
            if rows[i].stamp != 0usize || rows[i].value != -6i32 { return 1i32 }
        } else {
            if rows[i].stamp != i { return 2i32 }
            if rows[i].value != (1032usize - i).to_i32() * 2i32 - 6i32 { return 3i32 }
        }
    }
    0i32
}
"#;

#[test]
fn mutable_row_call_preserves_sentinels_and_offsets() {
    support::run_4_backends_i32(
        "parallel_redwood",
        SOURCE,
        &[("mutate_interior_rows", 0)],
        true,
    );
}

#[test]
fn parallel_row_call_cannot_alias_another_iteration() {
    for wrong in ["mut rows[i % 2usize]", "mut rows[0usize]"] {
        let source = SOURCE.replace("mut rows[i]", wrong);
        let codes = support::diag_codes(&support::check_diags(&source, Edition::V05, None, false));
        assert!(
            codes.iter().any(|code| code == "E0421"),
            "{wrong}: {codes:?}"
        );
    }
}

#[test]
fn loop_index_cannot_be_redirected_before_the_row_call() {
    let source = SOURCE
        .replace(
            "struct Entry",
            "fn reset(mut index: usize) { index = 2usize }\nstruct Entry",
        )
        .replace("update(mut rows[i]", "reset(mut i)\nupdate(mut rows[i]");
    let codes = support::diag_codes(&support::check_diags(&source, Edition::V05, None, false));
    assert!(codes.iter().any(|code| code == "E0405"), "{codes:?}");
}
