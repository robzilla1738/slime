//! Independent blind adversarial tests for C05 contract syntax.

use slime_diagnostics::FileId;
use slime_syntax::ast::{ItemKind, StmtKind};
use slime_syntax::{format_source, parse, ContractKind};

#[test]
fn contracts_contextual_and_boundary_cases() {
    // 1. Bare bool precondition before `{` must not treat `{ ... }` as struct literal.
    let src_bool = "fn f(a: bool) -> bool\n    requires a\n    ensures |out| out == a\n{\n    a\n}\n";
    let p = parse(FileId(0), src_bool);
    assert!(!p.diagnostics.has_errors(), "unexpected diags: {:?}", p.diagnostics);
    let ItemKind::Fn(f) = &p.module.items[0].kind else { panic!("expected fn") };
    assert_eq!(f.contracts.len(), 2);
    assert_eq!(f.contracts[0].kind, ContractKind::Requires);
    assert_eq!(f.contracts[1].kind, ContractKind::Ensures);
    assert_eq!(f.contracts[1].binder.as_ref().map(|i| i.name.as_str()), Some("out"));
    let fmt1 = format_source(src_bool).expect("format");
    let fmt2 = format_source(&fmt1).expect("format2");
    assert_eq!(fmt1, fmt2, "format must be idempotent");

    // 2. Contextual keywords remain usable as variable, field, and function names.
    let src_ctx = "fn requires(ensures: i32, invariant: i32, decreases: i32) -> i32\n    requires ensures >= 0\n    ensures |out| out == ensures + invariant + decreases\n{\n    let requires = ensures + invariant\n    requires + decreases\n}\n";
    let p2 = parse(FileId(0), src_ctx);
    assert!(!p2.diagnostics.has_errors(), "contextual names failed: {:?}", p2.diagnostics);
    let fmt_ctx1 = format_source(src_ctx).expect("format");
    let fmt_ctx2 = format_source(&fmt_ctx1).expect("format2");
    assert_eq!(fmt_ctx1, fmt_ctx2, "contextual format must be idempotent");

    // 3. Bodyless trait/extern fn signatures with contracts followed by another fn.
    let src_trait = "trait S {\n    fn get(self, i: usize) -> i32\n        requires i < 10usize\n        ensures |out| out >= 0\n    fn len(self) -> usize\n}\n";
    let p3 = parse(FileId(0), src_trait);
    assert!(!p3.diagnostics.has_errors(), "trait contract diags: {:?}", p3.diagnostics);
    let fmt_t1 = format_source(src_trait).expect("format");
    let fmt_t2 = format_source(&fmt_t1).expect("format2");
    assert_eq!(fmt_t1, fmt_t2, "trait contract format must be idempotent");

    // 4. `where` clause + generics + multiple contract kinds.
    let src_where = "fn f<T>(x: T) -> T where T: Ord\n    requires x == x\n    ensures |out| out == x\n    invariant x == x\n    decreases 0u64\n{\n    x\n}\n";
    let p4 = parse(FileId(0), src_where);
    assert!(!p4.diagnostics.has_errors(), "where+contracts diags: {:?}", p4.diagnostics);
    let fmt_w1 = format_source(src_where).expect("format");
    let fmt_w2 = format_source(&fmt_w1).expect("format2");
    assert_eq!(fmt_w1, fmt_w2, "where+contracts format must be idempotent");

    // 5. `let` inside body named `ensures` does not trigger contract parsing.
    let src_body = "fn g() -> i32 {\n    let ensures = 1\n    ensures\n}\n";
    let p5 = parse(FileId(0), src_body);
    assert!(!p5.diagnostics.has_errors());
    let ItemKind::Fn(fg) = &p5.module.items[0].kind else { panic!("expected fn") };
    assert!(fg.contracts.is_empty());
    let body = fg.body.as_ref().expect("fn body");
    assert!(matches!(body.stmts[0].kind, StmtKind::Let { .. }));
}

#[test]
fn contracts_malformed_clauses_emit_e0217_and_recover() {
    let cases = [
        ("missing_expr_before_brace", "fn f() -> i32 requires { 1 }"),
        ("missing_expr_before_next_kw", "fn f() -> i32 requires ensures |out| out == 1 { 1 }"),
        ("empty_binder_pipepipe", "fn f() -> i32 ensures || true { 1 }"),
        ("empty_binder_spaced", "fn f() -> i32 ensures | | true { 1 }"),
        ("multi_binder", "fn f() -> i32 ensures |a, b| a == b { 1 }"),
        ("binder_on_requires", "fn f() -> i32 requires |x| x > 0 { 1 }"),
        ("binder_on_invariant", "fn f() -> i32 invariant |i| i >= 0 { 1 }"),
        ("binder_on_decreases", "fn f() -> i32 decreases |d| d { 1 }"),
        ("missing_expr_after_binder", "fn f() -> i32 ensures |out| { 1 }"),
        ("binder_numeric", "fn f() -> i32 ensures |123| true { 1 }"),
    ];
    for (name, src) in cases {
        let p = parse(FileId(0), src);
        assert!(
            p.diagnostics.has_errors(),
            "case `{name}` must report an error: {src}"
        );
        let has_e0217 = p
            .diagnostics
            .as_slice()
            .iter()
            .any(|d| format!("{:?}", d.code).contains("E0217"));
        assert!(
            has_e0217 || name == "binder_numeric",
            "case `{name}` expected E0217, got {:?}",
            p.diagnostics
        );
    }

    // Check unclosed paren doesn't panic parser.
    let p_unclosed = parse(FileId(0), "fn f(x: i32) -> i32 requires (x > 0 { x }");
    assert!(p_unclosed.diagnostics.has_errors());
}
