//! Unstable dense positions must not change ownership of nested handles.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;
use slime_cranelift::{JitOptions, LiveSession};
use slime_vm::Value;

fn exercise(program: &str) {
    let mir = support::compile_mir_opts(
        "jit_row_lifetime",
        program,
        slime_check::PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("compile");
    assert_eq!(
        jit.call_by_name("run", vec![]).expect("execute"),
        Value::I32(27)
    );
    assert!(jit.alloc_count() > 0);
    assert_eq!(
        jit.free_count(),
        jit.alloc_count(),
        "leaked backing allocations"
    );
}

#[test]
fn scalar_control() {
    exercise(
        r#"
        pub fn run() -> i32 {
            let mut t = table.<i32>.new()
            let id = t.insert(27)
            t.remove(id)
            27
        }"#,
    );
}

#[test]
fn nested_rows_survive_compaction() {
    exercise(
        r#"
        struct Row { label: String, data: Vec<i32> }
        fn row(n: i32) -> Row {
            let mut data: Vec<i32> = Vec.new()
            data.push(n)
            Row { label: String.from("live"), data: data }
        }
        pub fn run() -> i32 {
            let mut t = table.<Row>.new()
            let a = t.insert(row(1))
            let b = t.insert(row(2))
            let _ = t.insert(row(3))
            t.remove(b)
            t.swap_remove(a)
            let _ = t.insert(row(4))
            t.clear()
            let _ = t.insert(row(5))
            27
        }"#,
    );
}

#[test]
fn failed_insert_consumes_only_rejected_row() {
    exercise(
        r#"
        struct Text { tag: String }
        pub fn run() -> i32 {
            let mut t = table.<Text>.with_capacity(1usize)
            let _ = t.insert(Text { tag: String.from("keep") })
            let rejected = t.try_insert(Text { tag: String.from("discard") })
            if rejected.is_ok() { return 3 }
            if t.len() != 1usize { return 5 }
            27
        }"#,
    );
}

#[test]
fn retain_keeps_only_surviving_handles() {
    exercise(
        r#"
        struct Text { tag: String, id: i32 }
        pub fn run() -> i32 {
            let mut t = table.<Text>.new()
            let _ = t.insert(Text { tag: String.from("a"), id: 1 })
            let _ = t.insert(Text { tag: String.from("b"), id: 2 })
            t.retain_mut(|mut row| { row.tag.push_str("!"); row.id == 2 })
            if t.len() != 1usize { return 5 }
            27
        }"#,
    );
}

#[test]
fn replacing_an_owned_row_releases_the_old_children() {
    exercise(
        r#"
        struct Text { tag: String }
        pub fn run() -> i32 {
            let mut t = table.<Text>.new()
            let key = t.insert(Text { tag: String.from("old") })
            if !t.set(key, Text { tag: String.from("new") }) { return 5 }
            27
        }"#,
    );
}

#[test]
fn converted_columns_keep_row_children_alive_and_release_them_on_drop() {
    exercise(
        r#"
        struct Tags { values: Vec<i32> }
        pub fn run() -> i32 {
            let mut t = table.<Tags>.with_capacity(2usize)
            let mut data: Vec<i32> = Vec.new()
            data.push(27)
            let _ = t.insert(Tags { values: data })
            let cols = t.into_columns()
            if cols.len() != 1usize { return 8 }
            27
        }"#,
    );
}

#[test]
fn repeated_layout_change_releases_each_set_of_slot_metadata() {
    exercise(
        r#"
        struct Row { id: i32 }
        pub fn run() -> i32 {
            let mut t = table.<Row>.with_capacity(2usize)
            let _ = t.insert(Row { id: 3 })
            let cols = t.into_columns()
            let rows = cols.into_table()
            let dense = rows.into_columns()
            let again = dense.into_table()
            if again.len() != 1usize { return 8 }
            27
        }"#,
    );
}

#[test]
fn columns_drop_rejected_removed_and_cleared_children() {
    exercise(
        r#"
        struct Tag { name: String, index: i32 }
        pub fn run() -> i32 {
            let mut cols = columns.<Tag>.with_capacity(2u32)
            cols.push(Tag { name: String.from("first"), index: 0 })
            cols.push(Tag { name: String.from("second"), index: 1 })
            let full = cols.try_push(Tag { name: String.from("third"), index: 2 })
            if full.is_ok() { return 4 }
            cols.retain_mut(|mut r| { r.index == 1 })
            if cols.len() != 1usize { return 5 }
            cols.clear()
            27
        }"#,
    );
}
