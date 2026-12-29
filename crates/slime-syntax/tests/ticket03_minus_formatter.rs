//! R17/Ticket 03 regressions for next-line unary minus parsing and comment-safe formatting.
use slime_diagnostics::FileId;
use slime_syntax::{format_module, format_source_with_edition, parse_with_edition, Edition};

fn parse_v05(src: &str) -> slime_syntax::ast::Module {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse diagnostics: {:?}",
        parsed.diagnostics
    );
    parsed.module
}

#[test]
fn indented_line_leading_minus_in_match_arm_parses_as_subtraction() {
    use slime_syntax::ast::{ExprKind, ItemKind};
    let src = "fn main() -> i32 {\n    match 2 {\n        2 => 10\n            - 3,\n        _ => 0,\n    }\n}\n";
    let module = parse_v05(src);
    let ItemKind::Fn(f) = &module.items[0].kind else {
        panic!("expected fn");
    };
    let body = f.body.as_ref().expect("body");
    let tail = body.tail.as_ref().expect("tail match");
    let ExprKind::Match { arms, .. } = &tail.kind else {
        panic!("expected match, got {:?}", tail.kind);
    };
    assert!(
        matches!(&arms[0].body.kind, ExprKind::Binary { .. }),
        "expected indented minus to continue arm body as subtraction, got {:?}",
        arms[0].body.kind
    );
}

#[test]
fn return_newline_minus_does_not_merge_into_return_statement() {
    use slime_syntax::ast::{ExprKind, ItemKind, StmtKind};
    let src = "fn f() -> i32 {\n    return\n        -5\n}\n";
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(
        parsed.diagnostics.has_errors(),
        "unreachable minus after return must be reported, not silently dropped"
    );
    let rendered = format!("{:?}", parsed.diagnostics.as_slice());
    assert!(rendered.contains("previous line"), "{rendered}");
    let module = parsed.module;
    let ItemKind::Fn(f) = &module.items[0].kind else {
        panic!("expected fn");
    };
    let body = f.body.as_ref().expect("body");
    let first = &body.stmts[0].kind;
    let StmtKind::Expr { expr, .. } = first else {
        panic!("expected return statement, got {first:?}");
    };
    assert!(matches!(expr.kind, ExprKind::Return { value: None }));
    assert!(
        matches!(body.tail.as_deref().map(|e| &e.kind), Some(ExprKind::Unary { .. })),
        "expected -5 as separate tail expression, got {:?}",
        body.tail.as_ref().map(|e| &e.kind)
    );
}

#[test]
fn format_twice_preserves_ast_for_minus_comments_and_parentheses() {
    let cases = [
        (
            "indented line comment",
            "fn main() -> i32 {\n    let x = 10\n        // subtract three\n        - 3\n    x\n}\n",
        ),
        (
            "trailing line comment",
            "fn main() -> i32 {\n    let x = 10 // subtract three\n        - 3\n    x\n}\n",
        ),
        (
            "indented block comment",
            "fn main() -> i32 {\n    let x = 10\n        /* subtract three */ - 3\n    x\n}\n",
        ),
        (
            "nested block comment",
            "fn main() -> i32 {\n    if true {\n        let x = 10\n            // subtract three\n            - 3\n        x\n    } else {\n        0\n    }\n}\n",
        ),
        (
            "comment split plus",
            "fn main() -> i32 {\n    let x = 10\n        // add three\n        +\n        3\n    x\n}\n",
        ),
        (
            "parenthesized continuation",
            "fn main() -> i32 {\n    let x = (10)\n        - (3)\n    x\n}\n",
        ),
        (
            "same indent unary tail with comment",
            "fn main() -> i32 {\n    let _ = 10\n    // unary negative tail\n    -5\n}\n",
        ),
        (
            "multiline parenthesized continuation",
            "fn main() -> i32 {\n    let x = (\n        10\n    )\n        - 3\n    x\n}\n",
        ),
        (
            "trailing block comment before minus",
            "fn main() -> i32 {\n    let x = 10 /* subtract */\n        - 3\n    x\n}\n",
        ),
        (
            "leading block comment line before minus",
            "fn main() -> i32 {\n    let x = 10\n        /* subtract */\n        - 3\n    x\n}\n",
        ),
        (
            "comment after minus on split line",
            "fn main() -> i32 {\n    let x = 10\n        -\n        // three\n        3\n    x\n}\n",
        ),
        (
            "two line comments before minus",
            "fn main() -> i32 {\n    let x = 10\n        // first\n        // second\n        - 3\n    x\n}\n",
        ),
        (
            "block comment before grouped expression",
            "fn main() -> i32 {\n    let x = (\n        /* ten */\n        10\n    )\n        - 3\n    x\n}\n",
        ),
        (
            "block comment after open paren before minus",
            "fn main() -> i32 {\n    let x = (/* ten */ 10)\n        - 3\n    x\n}\n",
        ),
        (
            "block comment no space before minus",
            "fn main() -> i32 {\n    let x = 10\n        /*c*/- 3\n    x\n}\n",
        ),
    ];
    for (label, src) in cases {
        let original = parse_v05(src);
        let canonical = format_module(&original);
        let once = format_source_with_edition(src, Edition::V05)
            .unwrap_or_else(|d| panic!("{label}: format failed: {d:?}"));
        let twice = format_source_with_edition(&once, Edition::V05)
            .unwrap_or_else(|d| panic!("{label}: second format failed: {d:?}"));
        assert_eq!(once, twice, "{label}: formatter must be idempotent:\n{once}\n---\n{twice}");
        let reparsed = parse_with_edition(FileId(0), &once, Edition::V05);
        assert!(
            !reparsed.diagnostics.has_errors(),
            "{label}: formatted source does not parse:\n{once}\n{:?}",
            reparsed.diagnostics
        );
        assert_eq!(
            format_module(&reparsed.module),
            canonical,
            "{label}: formatting changed the AST:\n{once}"
        );
    }
}

#[test]
fn discarded_line_leading_minus_is_an_actionable_error() {
    let src = "fn main() -> i32 {\n    let x = 10\n    - 3\n    x\n}\n";
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(parsed.diagnostics.has_errors(), "expected diagnostic for discarded leading minus");
    let rendered = format!("{:?}", parsed.diagnostics.as_slice());
    assert!(rendered.contains("previous line"), "diagnostic must suggest moving the operator:\n{rendered}");
}

#[test]
fn format_rewrites_block_then_line_comment_layout() {
    for (label, src) in [
        (
            "block then line",
            "fn main() -> i32 {\n    let x = 10\n        /* block */ // line\n        - 3\n    x\n}\n",
        ),
        (
            "line then block",
            "fn main() -> i32 {\n    let x = 10\n        // line\n        /* block */\n        - 3\n    x\n}\n",
        ),
    ] {
        let original = parse_v05(src);
        let canonical = format_module(&original);
        let once = format_source_with_edition(src, Edition::V05)
            .unwrap_or_else(|d| panic!("{label}: format failed: {d:?}"));
        assert_ne!(once, src, "{label}: noncanonical layout must be rewritten");
        assert_eq!(once.matches("/* block */").count(), 1, "{label}:\n{once}");
        assert_eq!(once.matches("// line").count(), 1, "{label}:\n{once}");
        let twice = format_source_with_edition(&once, Edition::V05)
            .unwrap_or_else(|d| panic!("{label}: second format failed: {d:?}"));
        assert_eq!(once, twice, "{label}: formatter must be idempotent:\n{once}\n---\n{twice}");
        let reparsed = parse_with_edition(FileId(0), &once, Edition::V05);
        assert!(
            !reparsed.diagnostics.has_errors(),
            "{label}: formatted source does not parse:\n{once}\n{:?}",
            reparsed.diagnostics
        );
        assert_eq!(
            format_module(&reparsed.module),
            canonical,
            "{label}: formatting changed the AST:\n{once}"
        );
    }
}
