//! Parser and formatter round-trip tests for D03 labelled loops and proposed `yield`.

use slime_diagnostics::FileId;
use slime_syntax::{format_source, parse};

fn round_trip(src: &str) -> String {
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "parse failed for:\n{src}\nerrs: {:?}",
        parsed.diagnostics
    );
    let formatted = format_source(src).expect("format should succeed");
    let reparsed = parse(FileId(0), &formatted);
    assert!(
        !reparsed.diagnostics.has_errors(),
        "reparse failed for:\n{formatted}\nerrs: {:?}",
        reparsed.diagnostics
    );
    let formatted2 = format_source(&formatted).expect("second format should succeed");
    assert_eq!(formatted, formatted2, "formatter must be idempotent");
    formatted
}

#[test]
fn labelled_loops_break_and_continue_round_trip() {
    let src = r#"fn search() -> i32 {
    let mut acc = 0i32
    'outer: for i in 0i32..5i32 {
        'mid: while i < 5i32 {
            if i == 1i32 {
                continue 'outer
            }
            let v = 'inner: loop {
                if i == 3i32 {
                    break 'outer
                }
                if i == 2i32 {
                    break 'inner 7i32
                }
                continue 'mid
            }
            acc += v
            break
        }
    }
    acc
}
"#;
    let out = round_trip(src);
    assert!(out.contains("'outer: for "), "{out}");
    assert!(out.contains("'mid: while "), "{out}");
    assert!(out.contains("'inner: loop "), "{out}");
    assert!(out.contains("continue 'outer"), "{out}");
    assert!(out.contains("break 'inner 7i32"), "{out}");
}

#[test]
fn newline_does_not_attach_label_to_break_or_continue() {
    let src = r#"fn f() {
    loop {
        break
        'next: loop {
            continue
            'other: while false {}
        }
    }
}
"#;
    let out = round_trip(src);
    assert!(out.contains("'next: loop"), "{out}");
    assert!(out.contains("'other: while"), "{out}");
    assert!(!out.contains("break 'next"), "{out}");
    assert!(!out.contains("continue 'other"), "{out}");
}

#[test]
fn yield_expr_and_contextual_ident_round_trip() {
    let gen = r#"fn evens(n: i32) -> Iter<i32> {
    for i in 0i32..n {
        if i % 2i32 == 0i32 {
            yield i
        }
    }
}
"#;
    let out = round_trip(gen);
    assert!(out.contains("yield i"), "{out}");

    let ident = r#"fn plain() -> i32 {
    let yield = 7i32
    yield + 1i32
}
"#;
    let out2 = round_trip(ident);
    assert!(out2.contains("let yield = 7i32"), "{out2}");
    assert!(out2.contains("yield + 1i32"), "{out2}");

    let sub = r#"fn plain_sub() -> i32 {
    let yield = 10i32
    yield - 1i32
}
"#;
    let out3 = round_trip(sub);
    assert!(out3.contains("yield - 1i32"), "{out3}");
    let p_sub = parse(FileId(0), sub);
    assert!(!p_sub.diagnostics.has_errors(), "{:?}", p_sub.diagnostics);
    let has_yield_expr = format!("{:?}", p_sub.module).contains("Yield {");
    assert!(!has_yield_expr, "expected binary subtraction, got Yield: {:?}", p_sub.module);

    let neg_gen = r#"fn neg() -> Iter<i32> {
    yield -1i32
}
"#;
    let out4 = round_trip(neg_gen);
    assert!(out4.contains("yield -1i32"), "{out4}");
}
