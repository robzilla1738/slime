//! Independent blind adversarial syntax/lexer/formatter tests for D03.

use slime_diagnostics::FileId;
use slime_syntax::{format_source, parse_with_edition, Edition};

fn parse_ok(src: &str) -> slime_syntax::ast::Module {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors for:\n{src}\n{:?}",
        parsed.diagnostics.into_vec()
    );
    parsed.module
}

fn assert_format_idempotent(src: &str) {
    let _ = parse_ok(src);
    let f1 = format_source(src).expect("first format");
    let _ = parse_ok(&f1);
    let f2 = format_source(&f1).expect("second format");
    assert_eq!(f1, f2, "formatter not idempotent:\n--- f1 ---\n{f1}\n--- f2 ---\n{f2}");
}

#[test]
fn labels_vs_chars_and_newline_disambiguation() {
    let src = r#"
fn test_labels() -> i32 {
    let ch: char = 'a'
    let esc: char = '\''
    let mut sum = 0i32
    'outer: for i in 0i32..4i32 {
        'mid: while sum < 10i32 {
            'inner: loop {
                if i == 1i32 && ch == 'a' && esc == '\'' {
                    continue 'outer
                }
                if i == 2i32 {
                    break 'mid
                }
                break 'inner
            }
            sum += 1i32
        }
    }
    let val = 'val_loop: loop {
        break 'val_loop 42i32
    }
    sum + val
}
"#;
    assert_format_idempotent(src);

    // Newline after bare `break` must NOT steal `'outer` from the following labelled loop.
    let newline_break = r#"
fn nl_break() {
    loop {
        break
        'outer: loop {
            break 'outer
        }
    }
}
"#;
    let m = parse_ok(newline_break);
    let body = match &m.items[0].kind {
        slime_syntax::ast::ItemKind::Fn(f) => f.body.as_ref().expect("fn body"),
        other => panic!("expected fn, got {other:?}"),
    };
    let loop_body = match &body.tail.as_ref().expect("loop tail").kind {
        slime_syntax::ast::ExprKind::Loop { body, .. } => body,
        other => panic!("expected loop, got {other:?}"),
    };
    assert!(
        matches!(
            &loop_body.stmts[0].kind,
            slime_syntax::ast::StmtKind::Expr { expr: e, .. }
                if matches!(&e.kind, slime_syntax::ast::ExprKind::Break { label: None, value: None })
        ),
        "bare break stole label across newline: {:?}",
        loop_body.stmts[0]
    );
}

#[test]
fn break_label_newline_does_not_eat_next_statement() {
    let src = r#"
fn f() -> i32 {
    let mut x = 0i32
    'outer: loop {
        if x == 0i32 {
            break 'outer
            x = 1i32
        }
    }
    x
}
"#;
    let m = parse_ok(src);
    let body = match &m.items[0].kind {
        slime_syntax::ast::ItemKind::Fn(f) => f.body.as_ref().expect("fn body"),
        other => panic!("expected fn, got {other:?}"),
    };
    let outer_body = match &body.stmts[1].kind {
        slime_syntax::ast::StmtKind::Expr { expr: e, .. } => match &e.kind {
            slime_syntax::ast::ExprKind::Loop { body, .. } => body,
            other => panic!("expected loop, got {other:?}"),
        },
        other => panic!("expected expr stmt, got {other:?}"),
    };
    let then_branch = match &outer_body.tail.as_ref().expect("if tail").kind {
        slime_syntax::ast::ExprKind::If { then_branch, .. } => then_branch,
        other => panic!("expected if, got {other:?}"),
    };
    assert_eq!(
        then_branch.stmts.len(),
        2,
        "`break 'outer` across newline swallowed the next statement: {:?}",
        then_branch.stmts
    );
    assert!(matches!(
        &then_branch.stmts[0].kind,
        slime_syntax::ast::StmtKind::Expr { expr: e, .. }
            if matches!(
                &e.kind,
                slime_syntax::ast::ExprKind::Break { label: Some(l), value: None } if l.name == "outer"
            )
    ));
}

#[test]
fn contextual_yield_and_effectful_closure_types_roundtrip() {
    let src = r#"
fn yield_var_ok() -> i32 {
    let yield = 7i32
    yield + 3i32
}

fn gen(n: i32) -> Iter<i32> {
    let mut i = 0i32
    while i < n {
        yield i
        i += 1i32
    }
}

fn apply_fx<F: Fn(i32) -> i32 uses { Stdio }>(f: F, x: i32) -> i32 uses { Stdio } {
    f(x)
}

fn make_mut_fx() -> FnMut(i32) -> i32 uses { Stdio } {
    let mut n = 0i32
    |x| {
        n += x
        n
    }
}
"#;
    assert_format_idempotent(src);
}

#[test]
fn malformed_labels_yield_and_closure_effects_emit_parse_errors() {
    for bad in [
        "fn f() { ': loop { break } }",
        "fn f() { 'a: let x = 1 }",
        "fn f() { loop { break ' } }",
        "fn f() { loop { continue ' } }",
        "fn f() -> Fn(i32) -> i32 uses { { |x| x }",
    ] {
        let parsed = parse_with_edition(FileId(0), bad, Edition::V05);
        assert!(
            parsed.diagnostics.has_errors(),
            "expected parse error for malformed source: {bad}"
        );
    }
}

#[test]
fn contextual_yield_subtraction_preserves_variable() {
    // When `yield` is a local variable, `yield - 1` is binary subtraction, not `yield (-1)`.
    let src = r#"
fn yield_minus() -> i32 {
    let yield = 10i32
    yield - 1i32
}
"#;
    let m = parse_ok(src);
    let body = match &m.items[0].kind {
        slime_syntax::ast::ItemKind::Fn(f) => f.body.as_ref().expect("fn body"),
        other => panic!("expected fn, got {other:?}"),
    };
    let tail = body.tail.as_ref().expect("tail expr");
    assert!(
        matches!(&tail.kind, slime_syntax::ast::ExprKind::Binary { .. }),
        "`let yield = 10; yield - 1` should parse as binary subtraction, got {:?}",
        tail.kind
    );
}
