//! The compiler must see precisely the tree and diagnostics that tools see.
use slime_diagnostics::FileId;
use slime_syntax::{parse_ast_with_edition, parse_with_edition, Edition};

fn compare(source: &str) {
    for edition in [Edition::V04, Edition::V05] {
        let file = FileId(147);
        let full = parse_with_edition(file, source, edition);
        let ast = parse_ast_with_edition(file, source, edition);
        assert_eq!(ast.module, full.module, "{edition:?} {source:?}");
        assert_eq!(ast.diagnostics, full.diagnostics, "{edition:?} {source:?}");
    }
}

#[test]
fn docs_recovery_and_implicit_line_breaks_match_lossless_parsing() {
    for gap in [
        " ",
        "\t\u{2003}",
        "\r",
        "\n",
        "\r\n",
        "/* a /* b */ c */",
        "/* a\r\nb */",
        "// line\r",
        "//// four\n",
        "/// café\r\n",
        "//! inside\n",
        "/* broken",
    ] {
        compare(&format!(
            "//! module\r\n{gap}/// body\npub fn f() -> i32 {{ 21{gap}+ 21 }}"
        ));
        compare(&format!(
            "fn f() {{ let x = 1{gap}.Next{gap}let y = x{gap}}}"
        ));
        compare(&format!("fn f(a: A<B<C>>){gap}{{\n{gap} @@@ {gap} \""));
    }
    for source in ["", "//", "///", "//! hi\n/*", "\u{feff}\r☃", "/**/ // \0\n"] {
        compare(source);
    }
}

#[test]
fn real_app_sources_match_in_both_editions() {
    compare(include_str!("../../../apps/slime_shop/server/main.slime"));
    compare(include_str!("../../../apps/dispatch/server/dispatch.slime"));
}
