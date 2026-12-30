//! Independent blind adversarial syntax, lexer, span, and formatter tests for D02.

use slime_diagnostics::FileId;
use slime_syntax::{format_source_with_edition, parse_with_edition, Edition};

fn parse_v05(src: &str) -> slime_syntax::ParseResult {
    parse_with_edition(FileId(0), src, Edition::V05)
}

fn fmt_roundtrip_v05(src: &str) -> String {
    let parsed = parse_v05(src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "parse failed for:\n{src}\ndiags: {:#?}",
        parsed.diagnostics
    );
    let formatted = format_source_with_edition(src, Edition::V05)
        .unwrap_or_else(|d| panic!("format failed for:\n{src}\ndiags: {d:#?}"));
    let reparsed = parse_v05(&formatted);
    assert!(
        !reparsed.diagnostics.has_errors(),
        "reparse failed after formatting:\n--- src ---\n{src}\n--- formatted ---\n{formatted}\ndiags: {:#?}",
        reparsed.diagnostics
    );
    let formatted2 = format_source_with_edition(&formatted, Edition::V05)
        .unwrap_or_else(|d| panic!("second format failed for:\n{formatted}\ndiags: {d:#?}"));
    assert_eq!(
        formatted, formatted2,
        "formatter not idempotent:\n--- src ---\n{src}\n--- fmt1 ---\n{formatted}\n--- fmt2 ---\n{formatted2}"
    );
    formatted
}

#[test]
fn quotes_in_braces_format_with_comments_stays_canonical() {
    // Regression probe: restore_comments calls lex() without Edition::V05,
    // which splits `"hi {"world"}"` into wrong tokens and silently skips formatting.
    let src = r#"// leading comment
fn greet() -> str {
    let s="hi {"world"}"  // trailing comment
    s
}
"#;
    let formatted = fmt_roundtrip_v05(src);
    assert!(
        formatted.contains("let s = "),
        "formatter silently abandoned formatting when comment met quoted interp:\n{formatted}"
    );
    assert!(
        formatted.contains("// leading comment") && formatted.contains("// trailing comment"),
        "formatter dropped comments:\n{formatted}"
    );
}

#[test]
fn quotes_in_braces_roundtrip_and_literal_braces_preserved() {
    let cases = [
        r#"fn f() -> str { "hi {"world"}" }"#,
        r#"fn f() -> str { "hi {\"world\"}" }"#,
        r#"fn f(ok: bool) -> str { "pick={if ok {"yes"} else {"no"}}" }"#,
        r#"fn f(ok: bool) -> str { "colon={if ok {"a:b"} else {"c:d"}}" }"#,
        r#"fn f(ok: bool) -> str { "brace={if ok {"{{" + "}}"} else {"x"}}" }"#,
        r#"fn f() -> str { "aligned={"hi":>5}" }"#,
        r#"fn f() -> str { "nested={"a {"b"}"}" }"#,
        r#"fn f() -> str { "esc={"a\"b"}" }"#,
        r#"fn f() -> str { "bs={"a\\"}" }"#,
        r#"fn f() -> str { "chars={'"'} {'{'} {'}'}" }"#,
        r#"fn f() -> str { "match={match 1 { 1 => "one", _ => "other" }}" }"#,
        r#"fn f() -> str { "json={\"a\": 1}" }"#,
    ];
    for src in cases {
        let _ = fmt_roundtrip_v05(src);
    }
}

#[test]
fn nested_escaped_literal_braces_survive_format_roundtrip() {
    // Inner literal `"{{x}}"` in V05 evaluates to the literal text `{x}`.
    // Formatting it as `"{x}"` inside V05 quotes silently turns it into an
    // interpolation of variable `x`!
    let src = r#"fn f() -> str { "out={"{{x}}"}" }"#;
    let formatted = fmt_roundtrip_v05(src);
    assert!(
        formatted.contains("{{x}}"),
        "formatting turned literal `{{{{x}}}}` into interpolation `{formatted}`"
    );
}

#[test]
fn raw_string_inside_format_braces_parses_cleanly() {
    let src = r##"fn f() -> str { "raw={r#"a"b"#}" }"##;
    let parsed = parse_v05(src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "raw string inside format braces should parse cleanly: {:#?}",
        parsed.diagnostics
    );
}

#[test]
fn v04_keeps_quotes_and_braces_literal() {
    let src = r#"fn f() -> str { "hi {\"world\"}" }"#;
    let parsed = parse_with_edition(FileId(0), src, Edition::V04);
    assert!(
        !parsed.diagnostics.has_errors(),
        "v04 parse failed: {:#?}",
        parsed.diagnostics
    );
    let body = match &parsed.module.items[0].kind {
        slime_syntax::ast::ItemKind::Fn(f) => f.body.as_ref().expect("body"),
        other => panic!("expected fn, got {other:?}"),
    };
    let tail = body.tail.as_ref().expect("tail");
    assert!(
        matches!(
            &tail.kind,
            slime_syntax::ast::ExprKind::Literal(slime_syntax::ast::Literal::String(s))
            if s == r#"hi {"world"}"#
        ),
        "v04 should keep braces literal, got {:?}",
        tail.kind
    );
}

#[test]
fn format_string_invalid_cases_diagnose_cleanly_without_panic() {
    let bad = [
        r#"fn f() -> str { "{"hi":z}" }"#,
        r#"fn f() -> str { "{"unterminated}" }"#,
        r#"fn f() -> str { "{"" }"#,
        r#"fn f() -> str { "{}" }"#,
        r#"fn f() -> str { "{42:-8x}" }"#,
    ];
    for src in bad {
        let parsed = parse_v05(src);
        assert!(
            parsed.diagnostics.has_errors(),
            "expected parse error for `{src}`"
        );
    }
}

#[test]
fn format_string_error_span_stays_inside_source_and_highlights_placeholder() {
    // Escaped quotes, newline, and multibyte UTF-8 before placeholder.
    let src = "fn f() -> str { \"αβ \\\"\\n {unknown_var}\" }";
    let parsed = parse_v05(src);
    // Parse succeeds; check byte spans in AST stay inside `src` and point at the placeholder.
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse error: {:#?}",
        parsed.diagnostics
    );
    let body = match &parsed.module.items[0].kind {
        slime_syntax::ast::ItemKind::Fn(f) => f.body.as_ref().expect("body"),
        other => panic!("expected fn, got {other:?}"),
    };
    let tail = body.tail.as_ref().expect("tail");
    if let slime_syntax::ast::ExprKind::FormatString { parts } = &tail.kind {
        let expr_span = parts
            .iter()
            .find_map(|p| match p {
                slime_syntax::ast::FormatPart::Expr { expr, .. } => Some(expr.span),
                _ => None,
            })
            .expect("placeholder expr");
        assert!(
            (expr_span.end as usize) <= src.len() && expr_span.start <= expr_span.end,
            "invalid expr span {expr_span:?} for len {}",
            src.len()
        );
        assert_eq!(
            &src[expr_span.start as usize..expr_span.end as usize],
            "unknown_var",
            "placeholder span drifted after escapes/utf-8"
        );
    } else {
        panic!("expected FormatString, got {:?}", tail.kind);
    }
}

#[test]
fn inline_mod_and_defer_format_roundtrip_and_comments() {
    let cases = [
        r#"// mod comment
mod math {
    /// adds two ints
    pub fn add(a: i32, b: i32) -> i32 {
        a + b
    }
}
"#,
        r#"mod empty {}
"#,
        r#"fn run() -> i32 {
    let mut x = 1
    // keep cleanup comment
    defer {
        x = 2
    }
    defer x = 3
    x
}
"#,
        r#"fn fallible(ok: bool) -> Result<i32, str> {
    let mut n = 0
    errdefer {
        n += 1
    }
    errdefer n += 2
    if ok { Ok(n) } else { Err("nope") }
}
"#,
        r#"fn num_fmt() -> str {
    42.to_string().as_str()
}
"#,
    ];
    for src in cases {
        let _ = fmt_roundtrip_v05(src);
    }
}

#[test]
fn defer_errdefer_rejected_in_expression_position_and_missing_body() {
    let bad = [
        "fn f() { let x = defer 1 }",
        "fn f() { let x = errdefer 1 }",
        "fn f() { defer }",
        "fn f() { errdefer }",
    ];
    for src in bad {
        let parsed = parse_v05(src);
        assert!(
            parsed.diagnostics.has_errors(),
            "expected parse error for `{src}`"
        );
    }
}
