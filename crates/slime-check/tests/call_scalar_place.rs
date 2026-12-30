//! Reading an i32 copies its value. Passing that same place as mut
//! instead holds an exclusive loan until the call finishes.
use slime_check::{check_module_with_edition, Edition};
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn diagnostics(param: &str, arg: &str, storage: &str) -> Vec<Option<&'static str>> {
    let src = format!(
        r#"
fn edit(mut a: i32, {param}) -> i32 {{
    a = 9i32
    z.len().to_i32()
}}
pub fn main() {{
    let mut b: Vec<i32> = Vec.new()
    b.push(11i32)
    let mut d: Vec<i32> = Vec.new()
    d.push(12i32)
    let _ = edit(mut {storage}.as_mut_slice()[0usize], {arg})
}}
"#
    );
    let mut sources = SourceMap::new();
    let file = sources.add_file("place.slime", &src);
    let parsed = parse(file, &src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    check_module_with_edition(&hir, Edition::V05)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.map(|c| c.as_str()))
        .collect()
}

#[test]
fn a_mutable_argument_keeps_the_temporary_slice_loan() {
    let mut missed = Vec::new();
    for (param, arg) in [
        ("z: [i32]", "b"),
        ("mut z: Vec<i32>", "mut b"),
        ("take z: Vec<i32>", "take b"),
    ] {
        let separate = diagnostics(param, arg, "d");
        assert!(separate.is_empty(), "{arg}: {separate:?}");
        let alias = diagnostics(param, arg, "b");
        if !alias.contains(&Some("E0404")) {
            missed.push((arg, alias));
        }
    }
    assert!(missed.is_empty(), "missed exclusive access: {missed:?}");
}
