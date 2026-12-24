//! Deterministic negative source corpus. Each mutation has a valid control.

use slime_check::check_module;
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn diagnostics(src: &str) -> Vec<Option<&'static str>> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("case.slime", src);
    let parsed = parse(file, src);
    assert!(parsed.diagnostics.is_empty(), "parse: {src}");
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(hir.diagnostics.is_empty(), "resolution: {src}");
    check_module(&hir)
        .diagnostics
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.map(|code| code.as_str()))
        .collect()
}

#[test]
fn invalid_source_corpus() {
    for seed in 0..400 {
        let mut expr = format!("{}", seed * 17);
        for bit in 0..(seed % 6) {
            let op = if seed & (1 << bit) == 0 { "+" } else { "-" };
            expr = format!("({expr} {op} {})", bit + 1);
        }
        let cases = [
            ("E0301", format!("fn f() -> bool {{ {expr} }}"), "bool", "i32"),
            ("E0312", format!("fn f(x: Option<i32>) -> i32 {{ match x {{ Some(v) => v + {expr}, }} }}"), ", }", ", None => 0, }"),
            ("E0313", format!("fn g() -> Option<i32> {{ Some({expr}) }}\nfn f() -> i32 {{ g()? }}"), "i32 { g()? }", "Option<i32> { Some(g()?) }"),
            ("E0404", format!("fn g(mut a: i32, mut b: i32) {{}}\nfn f() {{ let mut x = {expr}\nlet mut y = 0\ng(mut x, mut x) }}"), ", mut x)", ", mut y)"),
            ("E0406", format!("fn g(mut a: i32) {{}}\nfn f() {{ let mut x = {expr}\ng(x) }}"), "g(x)", "g(mut x)"),
        ];
        for (code, src, bad, fix) in cases {
            let control = src.replace(bad, fix);
            assert!(
                diagnostics(&control).is_empty(),
                "control {seed}: {control}"
            );
            let errors = diagnostics(&src);
            assert_eq!(
                errors.first(),
                Some(&Some(code)),
                "seed {seed}: {src} {errors:?}"
            );
        }
    }
}

#[test]
fn shift_operands_match_mir() {
    for op in ["<<", ">>"] {
        for (lhs, rhs, code) in [
            ("i64", "i32", "E0301"),
            ("u64", "u64", "E0301"),
            ("i32", "bool", "E0301"),
            ("f32", "u32", "E0302"),
        ] {
            let src = format!("fn f(x: {lhs}, y: {rhs}) -> {lhs} {{ x {op} y }}");
            assert_eq!(diagnostics(&src), [Some(code)], "{src}");
        }
        for rhs in ["1", "1u32", "1u8"] {
            let src = format!("fn f(x: i64) -> i64 {{ let mut z = x {op} {rhs}\nz {op}= {rhs}\nz }}");
            assert!(diagnostics(&src).is_empty(), "{src}");
        }
    }
}
