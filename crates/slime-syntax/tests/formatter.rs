//! Precedence and line-breaking regressions from production Slime code.
use slime_syntax::format_source;

fn stable(source: &str) -> String {
    let first = format_source(source).expect("source parses");
    assert_eq!(
        format_source(&first).expect("formatted source parses"),
        first
    );
    first
}

#[test]
fn nested_comparisons_are_non_associative() {
    for outer in ["==", "!=", "<", ">", "<=", ">="] {
        for inner in ["==", "!=", "<", ">", "<=", ">="] {
            let expr = format!("(a {inner} 0.0) {outer} (b {inner} 0.0)");
            let src = format!("pub fn differ(a: f32, b: f32) -> bool {{ {expr} }}");
            assert!(stable(&src).contains(&expr));
        }
    }
    assert!(stable("fn t() { (a + b) + (c + d) }").contains("a + b + (c + d)"));
    assert!(format_source("fn t() { a < b < c }").is_err());
}

#[test]
fn wide_literals_and_imports_break_per_item() {
    let src = r#"
use module.{nested.{first as renamed, second, third}, fourth, fifth, a_long_name_for_the_sixth_item, seventh}
fn card() -> Card {
    Card {
        title_color: 0xFFE8EAEDu32,
        body_color: 0xFF9AA0A6u32,
        border_color: 0xFF3C4043u32,
        corner_radius: 6.0,
        ..base
    }
}
"#;
    let formatted = stable(src);
    assert!(formatted
        .contains("use module.{\n    nested.{first as renamed, second, third},\n    fourth,"));
    assert!(formatted.contains("Card {\n        title_color: 0xFFE8EAEDu32,\n"));
    assert!(formatted.contains("        ..base,\n    }"));
    assert!(formatted.lines().all(|line| line.chars().count() <= 100));
    let short = stable("use a.{b,c}\nfn t(){ Card{x,y:20} }");
    assert!(short.contains("use a.{b, c}"));
    assert!(short.contains("Card { x, y: 20 }"));
}

#[test]
fn comments_survive_list_layout_and_parenthesis_changes() {
    let src = r#"// imports
use widgets.{Card, // visual
    Color, /* alias */ Size as Extent}

fn card() -> Card {
    // render
    Card { title: 1, // first
        body: /* keep */ (2), label: "// string" }
}
// end
"#;
    let result = stable(src);
    for comment in [
        "// imports",
        "// visual",
        "/* alias */",
        "// render",
        "// first",
        "/* keep */",
        "// end",
    ] {
        assert_eq!(result.matches(comment).count(), 1, "{result}");
    }
    assert!(result.contains("Card, // visual\n"), "{result}");
    assert!(result.contains("title: 1, // first\n"), "{result}");
    assert!(result.contains(r#"label: "// string""#));
}

#[test]
fn otherwise_empty_blocks_keep_their_comments() {
    let result = stable("fn wait() {\n    // pending\n}\n");
    assert_eq!(result, "fn wait() {\n    // pending\n}\n");
}
