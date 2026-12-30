//! Independent blind review tests for `StdModule::test_ranges` and
//! `StdModule::source_no_tests()` deduplication.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_diagnostics::SourceMap;
use slime_stdlib::{StdLayer, StdModule, ALL_MODULES};
use slime_syntax::ast::ItemKind;
use slime_syntax::{parse_with_edition, Edition};

fn apply_ranges_reference(src: &str, ranges: &[(u32, u32)]) -> String {
    let mut out = src.as_bytes().to_vec();
    for &(start, end) in ranges {
        for b in &mut out[start as usize..end as usize] {
            if *b != b'\n' && *b != b'\r' {
                *b = b' ';
            }
        }
    }
    String::from_utf8(out).expect("reference blanking preserves valid UTF-8")
}

#[test]
fn all_std_modules_match_range_invariants_bytes_spans_and_borrow_contract() {
    assert_eq!(ALL_MODULES.len(), 54, "expected 54 bundled std modules");
    let mut saw_non_empty = 0usize;
    let mut saw_empty = 0usize;

    for module in ALL_MODULES {
        let len = module.source.len();
        let mut prev_end = 0usize;
        for (idx, &(s, e)) in module.test_ranges.iter().enumerate() {
            let start = s as usize;
            let end = e as usize;
            assert!(
                start < end && end <= len,
                "{}: invalid range {start}..{end} for len {len}",
                module.path
            );
            assert!(
                idx == 0 || prev_end < start,
                "{}: ranges must be strictly sorted and non-adjacent ({prev_end} vs {start})",
                module.path
            );
            assert!(
                module.source.is_char_boundary(start) && module.source.is_char_boundary(end),
                "{}: range {start}..{end} splits UTF-8 code point",
                module.path
            );
            prev_end = end;
        }

        let stripped = module.source_no_tests();
        if module.test_ranges.is_empty() {
            saw_empty += 1;
            assert!(
                matches!(stripped, Cow::Borrowed(_)),
                "{}: empty test_ranges must borrow without allocating",
                module.path
            );
            assert!(
                std::ptr::eq(stripped.as_ref(), module.source),
                "{}: borrowed source must point to original static str",
                module.path
            );
        } else {
            saw_non_empty += 1;
            assert!(
                matches!(stripped, Cow::Owned(_)),
                "{}: non-empty test_ranges must return owned stripped string",
                module.path
            );
        }

        let expected = apply_ranges_reference(module.source, module.test_ranges);
        assert_eq!(
            stripped.as_bytes(),
            expected.as_bytes(),
            "{}: stripped output differs from reference range blanking",
            module.path
        );
        assert_eq!(
            stripped.len(),
            len,
            "{}: byte length changed",
            module.path
        );

        let orig_bytes = module.source.as_bytes();
        let stripped_bytes = stripped.as_bytes();
        let mut in_range = vec![false; len];
        for &(s, e) in module.test_ranges {
            for flag in &mut in_range[s as usize..e as usize] {
                *flag = true;
            }
        }
        for idx in 0..len {
            let ob = orig_bytes[idx];
            let sb = stripped_bytes[idx];
            if ob == b'\n' || ob == b'\r' {
                assert_eq!(sb, ob, "{}: newline byte changed at {idx}", module.path);
            } else if in_range[idx] {
                assert_eq!(sb, b' ', "{}: non-space byte inside range at {idx}", module.path);
            } else {
                assert_eq!(sb, ob, "{}: byte outside test_ranges changed at {idx}", module.path);
            }
        }

        let mut sources = SourceMap::new();
        let file = sources.add_file(module.path, module.source);
        let full = parse_with_edition(file, module.source, module.edition);
        assert!(
            !full.diagnostics.has_errors(),
            "{}: full parse failed",
            module.path
        );
        let clean = parse_with_edition(file, &stripped, module.edition);
        assert!(
            !clean.diagnostics.has_errors(),
            "{}: stripped parse failed",
            module.path
        );
        assert!(
            clean
                .module
                .items
                .iter()
                .all(|item| !matches!(item.kind, ItemKind::Test(_))),
            "{}: ItemKind::Test survived stripping",
            module.path
        );

        let expected_items: Vec<_> = full
            .module
            .items
            .iter()
            .filter(|item| !matches!(item.kind, ItemKind::Test(_)))
            .collect();
        assert_eq!(
            clean.module.items.len(),
            expected_items.len(),
            "{}: item count mismatch",
            module.path
        );
        for (actual, exp) in clean.module.items.iter().zip(expected_items) {
            assert_eq!(actual.span, exp.span, "{}: span mismatch", module.path);
            let (_, as_, ae) = sources.locate(actual.span).expect("locate actual span");
            let (_, es, ee) = sources.locate(exp.span).expect("locate expected span");
            assert_eq!(
                (as_.line, as_.column, ae.line, ae.column),
                (es.line, es.column, ee.line, ee.column),
                "{}: line/col mismatch",
                module.path
            );
            assert_eq!(actual, exp, "{}: AST mismatch", module.path);
        }
    }

    assert!(saw_non_empty > 0, "expected bundled modules with tests");
    let _ = saw_empty;
}

#[test]
fn synthetic_empty_utf8_crlf_and_full_span_edge_cases() {
    for src in ["", "pub fn ok() -> i32 { 1 }\r\n", "// café 中 🦀\r\nfn id() {}\r"] {
        let module = StdModule {
            name: "empty_case",
            path: "std/empty_case.slime",
            layer: StdLayer::Freestanding,
            edition: Edition::V04,
            source: src,
            test_ranges: &[],
        };
        let out = module.source_no_tests();
        assert!(matches!(out, Cow::Borrowed(_)));
        assert!(std::ptr::eq(out.as_ref(), src));
    }

    // Multi-byte UTF-8 (2-, 3-, and 4-byte) immediately before, inside, and after
    // blanked regions alongside CRLF, LF, and bare CR endings.
    let utf8_src = "/// café\r\ntest \"中🦀\" {\r\n  let s = \"é中🦀\"\r}\n// ok 🦀\r\n";
    let t_start = utf8_src.find("test ").expect("test start") as u32;
    let t_end = utf8_src.find("\n// ok").expect("test end") as u32;
    let utf8_ranges: &'static [(u32, u32)] = Box::leak(vec![(t_start, t_end)].into_boxed_slice());
    let module = StdModule {
        name: "utf8_crlf",
        path: "std/utf8_crlf.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: utf8_src,
        test_ranges: utf8_ranges,
    };
    let out = module.source_no_tests();
    assert!(matches!(out, Cow::Owned(_)));
    assert_eq!(out.len(), utf8_src.len());
    assert!(out.starts_with("/// café\r\n"));
    assert!(out.ends_with("\n// ok 🦀\r\n"));
    assert_eq!(
        out.as_ref(),
        apply_ranges_reference(utf8_src, module.test_ranges)
    );

    let full_src = "é\r\n中\n🦀\r";
    let full_ranges: &'static [(u32, u32)] =
        Box::leak(vec![(0, full_src.len() as u32)].into_boxed_slice());
    let full_mod = StdModule {
        name: "full_span",
        path: "std/full_span.slime",
        layer: StdLayer::Freestanding,
        edition: Edition::V04,
        source: full_src,
        test_ranges: full_ranges,
    };
    let full_out = full_mod.source_no_tests();
    assert_eq!(full_out.as_ref(), "  \r\n   \n    \r");
    assert_eq!(full_out.len(), full_src.len());
}

#[test]
fn real_build_rs_scanner_handles_utf8_crlf_comments_and_adjacent_tests() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let build_rs = fs::read_to_string(manifest_dir.join("build.rs")).expect("read build.rs");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    let scratch = std::env::temp_dir().join(format!(
        "slime_stdlib_dedup_review_{}_{nanos}",
        std::process::id()
    ));
    let src_path = scratch.with_extension("rs");
    let bin_path = scratch.with_extension("bin");

    let harness = r###"
#[cfg(test)]
mod review_tests {
    use super::find_top_level_test_ranges;

    fn strip(src: &str) -> String {
        let mut out = src.as_bytes().to_vec();
        for (s, e) in find_top_level_test_ranges(src) {
            assert!(src.is_char_boundary(s as usize) && src.is_char_boundary(e as usize));
            for b in &mut out[s as usize..e as usize] {
                if *b != b'\n' && *b != b'\r' {
                    *b = b' ';
                }
            }
        }
        String::from_utf8(out).expect("utf-8 preserved")
    }

    #[test]
    fn utf8_crlf_comments_and_adjacent_ranges() {
        let src = concat!(
            "//! module header café 🦀\r\n",
            "@!no_alloc\r\n",
            "/// doc with 中 and 🦀\r\n",
            "@tag(\"é\")\r\n",
            "pub test \"first 🦀\" uses { io } replay \"r#\" { let s = \"test \\\"x\\\" {}\"; }\r\n",
            "test \"adj1\" {}test \"adj2\" {}\n",
            "/* /* test \"nested_comment\" {} */ */\n",
            "//// not a doc comment\n",
            "test \"after_quad\" { let r = r#\"test \"raw\" {}\"#; }\n",
            "fn keep() { let x = \"café\"; let y = '🦀'; }\r\n",
        );
        let ranges = find_top_level_test_ranges(src);
        assert_eq!(ranges.len(), 3, "adjacent tests must merge: {ranges:?}");
        for pair in ranges.windows(2) {
            assert!(pair[0].1 < pair[1].0, "ranges must be strictly separated");
        }
        let stripped = strip(src);
        assert_eq!(stripped.len(), src.len());
        assert!(stripped.contains("//! module header café 🦀\r\n"));
        assert!(stripped.contains("@!no_alloc\r\n"));
        assert!(stripped.contains("/* /* test \"nested_comment\" {} */ */\n"));
        assert!(stripped.contains("//// not a doc comment\n"));
        assert!(stripped.contains("fn keep() { let x = \"café\"; let y = '🦀'; }\r\n"));
        assert!(!stripped.contains("first 🦀"));
        assert!(!stripped.contains("adj1"));
        assert!(!stripped.contains("adj2"));
        assert!(!stripped.contains("after_quad"));
        let orig_nl: Vec<_> = src.bytes().enumerate().filter(|&(_, b)| b == b'\n' || b == b'\r').collect();
        let new_nl: Vec<_> = stripped.bytes().enumerate().filter(|&(_, b)| b == b'\n' || b == b'\r').collect();
        assert_eq!(new_nl, orig_nl);

        let no_tests = "/* test \"c\" {} */\r\nfn only() -> i32 { 1 }\r\n";
        assert!(find_top_level_test_ranges(no_tests).is_empty());
    }
}
"###;

    let combined = format!("{build_rs}\n{harness}");
    fs::write(&src_path, combined).expect("write scanner test harness");
    let status = Command::new("rustc")
        .args(["--edition=2021", "--test", "-o"])
        .arg(&bin_path)
        .arg(&src_path)
        .status()
        .expect("compile build.rs harness");
    let _ = fs::remove_file(&src_path);
    assert!(status.success(), "rustc failed on build.rs harness");

    let run = Command::new(&bin_path)
        .output()
        .expect("run build.rs harness");
    let _ = fs::remove_file(&bin_path);
    assert!(
        run.status.success(),
        "build.rs harness failed:\n{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}
