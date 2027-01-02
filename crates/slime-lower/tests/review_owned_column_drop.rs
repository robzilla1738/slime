//! A change of layout should not lose dynamically owned children.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

fn balance(source: &str) {
    let module = support::compile_mir_opts(
        "review_owned_column_drop",
        source,
        slime_check::PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let mut jit = slime_cranelift::LiveSession::new(module, Default::default()).expect("link");
    let result = jit.call_by_name("main", vec![]).expect("execute");
    assert_eq!(result, slime_vm::Value::I32(1));
    assert!(jit.alloc_count() > 0);
    assert_eq!(jit.alloc_count(), jit.free_count());
}

#[test]
fn scalar_round_trip() {
    balance(
        r#"
        @copy
        struct Item { number: u32 }
        pub fn main() -> i32 {
            let mut rows = table.<Item>.with_capacity(3u32)
            let _ = rows.insert(Item { number: 3u32 })
            let cols = rows.into_columns()
            let again = cols.into_table()
            again.len().to_i32()
        }"#,
    );
}

#[test]
fn release_owner_without_conversion() {
    balance(
        r#"
        struct Item { label: String }
        pub fn main() -> i32 {
            let mut rows = table.<Item>.with_capacity(3u32)
            let _ = rows.insert(Item { label: String.from("kept") })
            rows.len().to_i32()
        }"#,
    );
}

#[test]
fn release_owner_after_conversion() {
    balance(
        r#"
        struct Item { label: String }
        pub fn main() -> i32 {
            let mut rows = table.<Item>.with_capacity(3u32)
            let _ = rows.insert(Item { label: String.from("kept") })
            let cols = rows.into_columns()
            cols.len().to_i32()
        }"#,
    );
}
