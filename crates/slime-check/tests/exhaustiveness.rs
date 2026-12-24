//! Cases where checking a single constructor or column loses essential coverage information.
use slime_check::check_module;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn assert_coverage(source: &str, complete: bool) {
    let parsed = parse(FileId(0), source);
    assert!(
        parsed.diagnostics.is_empty(),
        "{source}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        hir.diagnostics.is_empty(),
        "{source}\n{:?}",
        hir.diagnostics
    );
    let errors: Vec<_> = check_module(&hir)
        .diagnostics
        .into_iter()
        .filter(|d| d.is_error())
        .collect();
    let codes: Vec<_> = errors
        .iter()
        .filter_map(|d| d.code.map(|c| c.as_str()))
        .collect();
    let expected: &[&str] = if complete { &[] } else { &["E0312"] };
    assert_eq!(codes, expected, "{source}\n{errors:?}");
}

#[test]
fn nested_products_preserve_row_correlations() {
    for (ty, prefix, arms, complete) in [
        (
            "Option<Option<u32>>",
            "",
            "Some(Some(x)) => 1, Some(None) => 7, None => 8",
            true,
        ),
        (
            "Option<Option<u32>>",
            "",
            "Some(Some(x)) => 1, Some(None) if false => 7, None => 8",
            false,
        ),
        (
            "Result<u32,E>",
            "enum E { A, B }",
            "Ok(_) => 0, Err(.A) => 1, Err(.B) => 2",
            true,
        ),
        (
            "Result<u32,E>",
            "enum E { A, B }",
            "Ok(_) => 0, Err(.A) => 1",
            false,
        ),
        ("(bool,bool)", "", "(true, _) => 1, (false, _) => 2", true),
        (
            "(bool,bool)",
            "",
            "(true, true) => 1, (false, false) => 2",
            false,
        ),
        (
            "(bool,bool)",
            "",
            "(true, true) | (true, false) => 1, (false, _) => 2",
            true,
        ),
        (
            "Option<bool>",
            "",
            "Some(true | false) => 1, None => 2",
            true,
        ),
        ("[bool; 2]", "", "[true, _] => 1, [false, _] => 2", true),
        ("[bool; 2]", "", "[true, _] => 1, [_, false] => 2", false),
        (
            "S",
            "struct S { x: bool, y: bool }",
            "S { y: true, .. } => 1, S { x: _, y: false } => 2",
            true,
        ),
        (
            "S",
            "struct S { x: bool, y: bool }",
            "S { y: true, .. } => 1, S { x: true, .. } => 2",
            false,
        ),
        (
            "E",
            "enum E { A(bool), B }",
            ".A(true) => 0, .A(false) => 1, .B => 2",
            true,
        ),
        (
            "E",
            "enum E { A { b: bool }, B }",
            ".A { b: true } => 0, .A { b: false } => 1, .B => 2",
            true,
        ),
        ("u8", "", "0..128 => 0, 128..=255 => 1", true),
        ("u8", "", "0..128 => 0, 129..=255 => 1", false),
        ("i8", "", "-128..0 => 0, 0..=127 => 1", true),
        ("u64", "", "0..=18446744073709551615 => 1", true),
    ] {
        assert_coverage(
            &format!("{prefix}\nfn f(t: {ty}) -> i32 {{ match t {{ {arms} }} }}"),
            complete,
        );
    }
}
