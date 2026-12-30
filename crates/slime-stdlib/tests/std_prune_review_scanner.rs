//! Independent adversarial tests for `build.rs`'s `strip_top_level_tests` scanner
//! and `std/*.slime` diagnostic span line/col parity.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_diagnostics::SourceMap;
use slime_stdlib::{get_module, ALL_MODULES};
use slime_syntax::ast::ItemKind;
use slime_syntax::parse_with_edition;

fn run_real_build_rs_scanner_tests() {
    let build_rs_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("build.rs");
    let build_rs = fs::read_to_string(&build_rs_path).expect("read build.rs");

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_stdlib_scanner_review_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    let src_path = dir.join("scanner_test.rs");
    let bin_path = dir.join("scanner_test_bin");

    let harness = r###"
#[cfg(test)]
mod adversarial {
    fn strip_top_level_tests(src: &str) -> String {
        let mut out = src.as_bytes().to_vec();
        for (start, end) in super::find_top_level_test_ranges(src) {
            for byte in &mut out[start as usize..end as usize] {
                if *byte != b'\n' && *byte != b'\r' {
                    *byte = b' ';
                }
            }
        }
        String::from_utf8(out).expect("stripping tests preserves UTF-8")
    }

    fn assert_len_and_newlines_preserved(orig: &str, stripped: &str, label: &str) {
        assert_eq!(stripped.len(), orig.len(), "{label}: byte length changed");
        let orig_nl: Vec<(usize, u8)> = orig
            .bytes()
            .enumerate()
            .filter(|&(_, b)| b == b'\n' || b == b'\r')
            .collect();
        let stripped_nl: Vec<(usize, u8)> = stripped
            .bytes()
            .enumerate()
            .filter(|&(_, b)| b == b'\n' || b == b'\r')
            .collect();
        assert_eq!(stripped_nl, orig_nl, "{label}: newline offsets changed");
    }

    #[test]
    fn raw_strings_escapes_chars_nested_comments_and_attrs() {
        let src = concat!(
            "//! module doc stays\n",
            "//// banner comment stays\n",
            "/// doc for kept fn stays\n",
            "pub fn test() -> i32 { 1 }\n",
            "pub struct Holder { pub test: i32 }\n",
            "pub fn test_helper() -> i32 { 2 }\n",
            "@tag(\"test \\\"fake\\\" { }\")\n",
            "@raw(r#\"}\"\"#)\n",
            "/// doc for removed test\n",
            "pub test r#\"escaped \\\"name\\\" café 🚀\"# (forall x: i32) uses { Clock } replay r#\"rep\"# releases \"rel\" {\n",
            "    let c1 = '{'\n",
            "    let c2 = '}'\n",
            "    let c3 = '\\''\n",
            "    let c4 = '\\\\'\n",
            "    let c5 = '\\x7d'\n",
            "    let c6 = '\\u{7D}'\n",
            "    let s1 = \"}\\\"\\\\\"\n",
            "    let s2 = \"\\\\\"\n",
            "    let r1 = r#\"}\"#\n",
            "    let r2 = r##\"}\" # } \"# }\"##\n",
            "    /* outer /* inner } \" ' */ still outer } */\n",
            "    // line } \" comment\n",
            "    let utf = \"日本語 🚀\"\n",
            "    let _ = (x, c1, c2, c3, c4, c5, c6, s1, s2, r1, r2, utf)\n",
            "}\n",
            "pub fn kept_after() -> i32 { 3 }\n",
            "test \"same_line\" { let y = '}' } pub fn after_same_line() -> i32 { 4 }\n",
            "/// doc on test with module attr reset\n",
            "@!inner_attr\n",
            "test \"eof_no_newline\" { let z = \"}\" }",
        );

        let stripped = strip_top_level_tests(src);
        assert_len_and_newlines_preserved(src, &stripped, "complex");

        assert!(stripped.contains("//! module doc stays"));
        assert!(stripped.contains("//// banner comment stays"));
        assert!(stripped.contains("/// doc for kept fn stays"));
        assert!(stripped.contains("pub fn test() -> i32 { 1 }"));
        assert!(stripped.contains("pub struct Holder { pub test: i32 }"));
        assert!(stripped.contains("pub fn test_helper() -> i32 { 2 }"));
        assert!(stripped.contains("pub fn kept_after() -> i32 { 3 }"));
        assert!(stripped.contains("pub fn after_same_line() -> i32 { 4 }"));
        assert!(stripped.contains("@!inner_attr"));

        assert!(!stripped.contains("@tag("));
        assert!(!stripped.contains("@raw("));
        assert!(!stripped.contains("/// doc for removed test"));
        assert!(!stripped.contains("café"));
        assert!(!stripped.contains("日本語"));
        assert!(!stripped.contains("\"same_line\""));
        assert!(!stripped.contains("eof_no_newline"));
        assert!(!stripped.contains("let z ="));

        assert_eq!(
            stripped.find("pub fn after_same_line()"),
            src.find("pub fn after_same_line()"),
            "same-line column offset shifted"
        );
        assert_eq!(
            stripped.find("pub fn kept_after()"),
            src.find("pub fn kept_after()"),
            "following item byte offset shifted"
        );
    }

    #[test]
    fn crlf_utf8_trailing_eof_and_attr_boundaries() {
        let src = "/// doc\r\npub test \"crlf café\" {\r\n    let s = r#\"{\"#\r\n}\r\npub fn keep() -> i32 { 7 }";
        let stripped = strip_top_level_tests(src);
        assert_len_and_newlines_preserved(src, &stripped, "crlf");
        assert!(!stripped.contains("crlf café"));
        assert!(!stripped.contains("/// doc"));
        assert_eq!(stripped.find("pub fn keep()"), src.find("pub fn keep()"));
        assert!(stripped.ends_with("pub fn keep() -> i32 { 7 }"));

        let attr_nl = "@skip\n(1)\ntest \"t\" { }\nfn end() {}";
        let stripped_attr = strip_top_level_tests(attr_nl);
        assert_len_and_newlines_preserved(attr_nl, &stripped_attr, "attr_nl");
        assert!(stripped_attr.contains("@skip"));
        assert!(stripped_attr.contains("(1)"));
        assert!(!stripped_attr.contains("test \"t\""));
        assert!(stripped_attr.contains("fn end() {}"));

        let reset = "/// detached\n//! inner\ntest \"gone\" { }\n/// stay\npub fn stay() {}";
        let stripped_reset = strip_top_level_tests(reset);
        assert_len_and_newlines_preserved(reset, &stripped_reset, "reset");
        assert!(stripped_reset.contains("/// detached"));
        assert!(stripped_reset.contains("//! inner"));
        assert!(!stripped_reset.contains("gone"));
        assert!(stripped_reset.contains("/// stay"));
        assert!(stripped_reset.contains("pub fn stay() {}"));

        let not_test = "test \"no_body\"\nfn ok() {}";
        assert_eq!(strip_top_level_tests(not_test), not_test);
    }

    #[test]
    fn unterminated_and_edge_literals_do_not_panic() {
        for sample in [
            "test \"unterminated { ",
            "test \"ok\" { let c = '\\'' ; let s = \"",
            "test \"ok\" { let r = r##\"abc",
            "test \"ok\" { /* /* unclosed",
            "test \"ok\" { let c = '\\u{1F600",
            "test \"ok\" { let x = '\\",
            "test \"ok\" { let y = 'a\n} fn after() {}",
            "r#foo test \"ok\" { }",
            "test \"ok\" { let q = '' }",
            "test \"ok\" uses { Clock } { let a = r#foo; let b = r\"x\"; }",
        ] {
            let stripped = strip_top_level_tests(sample);
            assert_len_and_newlines_preserved(sample, &stripped, sample);
        }
    }
}
"###;
    fs::write(&src_path, format!("{build_rs}\n{harness}")).expect("write scanner harness");

    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let compile = Command::new(rustc)
        .args(["--edition", "2021", "--test", "-o"])
        .arg(&bin_path)
        .arg(&src_path)
        .output()
        .expect("run rustc on build.rs harness");
    assert!(
        compile.status.success(),
        "rustc failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&compile.stdout),
        String::from_utf8_lossy(&compile.stderr)
    );

    let run = Command::new(&bin_path)
        .output()
        .expect("execute scanner test binary");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "scanner tests failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn build_rs_scanner_handles_adversarial_inputs() {
    run_real_build_rs_scanner_tests();
}

#[test]
fn scanner_diagnostic_line_col_parity_matches_original_std_sources() {
    for name in ["http", "utf8", "collections", "ui", "map", "str"] {
        let module = get_module(name).expect("std module");
        let mut full_sources = SourceMap::new();
        let full_file = full_sources.add_file(module.path, module.source());
        let mut stripped_sources = SourceMap::new();
        let stripped_src = module.source_no_tests();
        let stripped_file = stripped_sources.add_file(module.path, stripped_src.as_ref());

        let full = parse_with_edition(full_file, module.source(), module.edition);
        let stripped = parse_with_edition(stripped_file, &stripped_src, module.edition);
        assert!(!full.diagnostics.has_errors(), "{name}: full parse failed");
        assert!(
            !stripped.diagnostics.has_errors(),
            "{name}: stripped parse failed"
        );

        let expected: Vec<_> = full
            .module
            .items
            .iter()
            .filter(|i| !matches!(i.kind, ItemKind::Test(_)))
            .collect();
        assert_eq!(stripped.module.items.len(), expected.len(), "{name}");
        for (actual_item, expected_item) in stripped.module.items.iter().zip(expected) {
            let (_, a_start, a_end) = full_sources.locate(actual_item.span).expect("locate in orig");
            let (_, e_start, e_end) =
                stripped_sources.locate(expected_item.span).expect("locate in stripped");
            assert_eq!(
                (a_start.line, a_start.column, a_end.line, a_end.column),
                (e_start.line, e_start.column, e_end.line, e_end.column),
                "{name}: line/col parity broke for item span {:?}",
                actual_item.span
            );
        }
    }

    for module in ALL_MODULES {
        let mut sources = SourceMap::new();
        let stripped_src = module.source_no_tests();
        let file = sources.add_file(module.path, stripped_src.as_ref());
        let parsed = parse_with_edition(file, &stripped_src, module.edition);
        assert!(
            !parsed.module.items.iter().any(|i| matches!(i.kind, ItemKind::Test(_))),
            "{}: test item survived",
            module.path
        );
    }
}
