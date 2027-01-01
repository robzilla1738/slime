//! A Slime buffer get already yields a by-value Option for Copy elements.
use slime_migrate::{translate_source, MigrateOptions};

fn translate(src: &str) -> (String, usize) {
    let m = translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    let n = m
        .diagnostics
        .iter()
        .filter(|d| d.code == "M_CLONED_COPIED")
        .count();
    (m.slime_source, n)
}

#[test]
fn access_by_value_preserves_bounds_and_never_duplicates_the_index() {
    let (out, flags) = translate(
        r#"
fn index() -> usize { 2 }
pub fn edges(xs: &[i32], list: &Vec<i32>) -> i32 {
    let a = xs.first().copied().unwrap_or(1);
    let b = list.last().cloned().unwrap_or(2);
    let c = xs.get(index()).copied().unwrap_or(3);
    a + b + c
}
"#,
    );
    assert_eq!(flags, 0, "{out}");
    assert!(out.contains("xs.get(0usize)"), "{out}");
    assert!(
        out.contains("list.get(list.len().saturating_sub(1usize))"),
        "{out}"
    );
    assert_eq!(out.matches("index()").count(), 2, "{out}");
}

#[test]
fn uncertain_ownership_and_custom_clone_stay_visible() {
    let (out, flags) = translate(
        r#"
#[derive(Copy)] struct Key(i32);
impl Clone for Key { fn clone(&self) -> Self { Key(self.0 + 1) } }
fn a(xs: &[String]) -> Option<String> { xs.first().cloned() }
fn b(xs: &[Key]) -> Option<Key> { xs.last().cloned() }
fn c(x: Option<&i32>) -> Option<i32> { x.copied() }
fn d(xs: &[*const u8]) -> Option<*const u8> { xs.get(0).copied() }
"#,
    );
    assert_eq!(flags, 4, "{out}");
}

#[test]
fn local_dispatch_must_be_known_before_eliding_a_conversion() {
    for declarations in [
        "use other::Lookup;",
        "use other::*;",
        "use other::{Row as Vec};",
        "trait Special { fn last(&self) -> Option<&i32>; }",
        "use other::Lookup as _;",
    ] {
        let (out, flags) = translate(&format!(
            "{declarations} fn sample(v: &Vec<i32>) -> Option<i32> {{ v.last().copied() }}"
        ));
        assert_eq!(flags, 1, "{declarations}\n{out}");
    }
    let (out, flags) = translate(
        "use std::vec::Vec; fn sample(v: &Vec<i32>) -> Option<i32> { v.last().copied() }",
    );
    assert_eq!(flags, 0, "{out}");
}
