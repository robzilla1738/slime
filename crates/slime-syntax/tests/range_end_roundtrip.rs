//! Regression tests ensuring formatter preserves required parentheses on range
//! endpoints whose leading token is not accepted by `starts_expr_after_range()`.

#![allow(missing_docs)]

use slime_diagnostics::FileId;
use slime_syntax::{format_module, parse_with_edition, Edition};

fn assert_roundtrip(src: &str) {
    for edition in [Edition::V04, Edition::V05] {
        let parsed = parse_with_edition(FileId(0), src, edition);
        assert!(
            !parsed.diagnostics.has_errors(),
            "input failed to parse ({edition:?}): {src}\n{:?}",
            parsed.diagnostics.as_slice()
        );
        let once = format_module(&parsed.module);
        let reparsed = parse_with_edition(FileId(0), &once, edition);
        assert!(
            !reparsed.diagnostics.has_errors(),
            "formatted output failed to parse ({edition:?}):\n{once}\n{:?}",
            reparsed.diagnostics.as_slice()
        );
        let twice = format_module(&reparsed.module);
        assert_eq!(once, twice, "formatter not idempotent ({edition:?})");
    }
}

#[test]
fn range_end_preserves_required_parens_and_omits_spurious_ones() {
    let cases = [
        "fn f(k: i32) {\n    for i in 2usize..(if k == 2i32 { 4usize } else { 6usize }) {\n        let _ = i\n    }\n}\n",
        "fn f(k: i32) {\n    for i in 0usize..=(match k { 0i32 => 2usize, _ => 3usize }) {\n        let _ = i\n    }\n}\n",
        "fn f(c: bool) {\n    let _ = 0..(if c { 1 } else { 2 } + 1)\n}\n",
        "fn f() {\n    for i in 0..({ let n = 3; n }) {\n        let _ = i\n    }\n}\n",
        "fn f(c: bool) {\n    for i in 0..((if c { [1, 2] } else { [3, 4] })[0usize]) {\n        let _ = i\n    }\n}\n",
        "fn f() {\n    for i in 0..10 {\n        let _ = i\n    }\n}\n",
    ];
    for case in cases {
        assert_roundtrip(case);
    }
    let parsed = parse_with_edition(FileId(0), cases[5], Edition::V05);
    let formatted = format_module(&parsed.module);
    assert!(formatted.contains("0..10"), "simple range gained spurious parens: {formatted}");
}
