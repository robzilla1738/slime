//! Independent blind adversarial tests for T06 (`slime-diagnostics`).

use slime_diagnostics::{
    apply_non_overlapping_edits, group_diagnostics_by_cause, render_diagnostics_grouped_json,
    synthesize_edition_05_brace_edits, synthesize_suggestions, Applicability, Diagnostic,
    ErrorCode, FixContext, SourceFile, SourceMap, Span, Suggestion,
};

#[test]
fn utf16_and_line_col_roundtrip_unicode_crlf_and_surrogate_rejection() {
    let src = "fn α() {\r\n\tlet s = \"😀中é\"\r\n    let end_here = 1";
    let sf = SourceFile::new(slime_diagnostics::FileId(0), "unicode.slime", src);

    // Every character boundary round-trips byte -> utf16 -> byte cleanly.
    for (byte_idx, ch) in src.char_indices() {
        if ch == '\r' || (ch == '\n' && byte_idx > 0 && src.as_bytes()[byte_idx - 1] == b'\r') {
            continue;
        }
        let (line, col16) = sf.utf16_pos(byte_idx as u32);
        let back = sf.offset_from_utf16(line, col16).expect("char boundary roundtrip");
        assert_eq!(back, byte_idx, "mismatch at char {ch:?} byte {byte_idx}");
    }

    // Inside the 4-byte emoji '😀' (2 UTF-16 code units), mid-surrogate returns None.
    let emoji_byte = src.find('😀').expect("emoji present");
    let (emoji_line, emoji_col16) = sf.utf16_pos(emoji_byte as u32);
    assert_eq!(sf.offset_from_utf16(emoji_line, emoji_col16 + 1), None);
    let after_emoji = emoji_byte + '😀'.len_utf8();
    assert_eq!(sf.utf16_pos(after_emoji as u32), (emoji_line, emoji_col16 + 2));

    // Mid-UTF-8 byte offsets clamp down to the owning char boundary without panicking.
    for extra in 1..4 {
        assert_eq!(
            sf.utf16_pos((emoji_byte + extra) as u32),
            (emoji_line, emoji_col16)
        );
    }

    // Out-of-bounds line and byte offsets are safe.
    assert_eq!(sf.offset_from_utf16(99, 0), None);
    let eof_pos = sf.utf16_pos(src.len() as u32 + 50);
    assert_eq!(eof_pos, sf.utf16_pos(src.len() as u32));
}

#[test]
fn apply_non_overlapping_edits_rejects_overlapping_inverted_oob_and_mid_utf8() {
    let src = "let s = \"😀abc\"\n";
    let fid = slime_diagnostics::FileId(0);
    let emoji = src.find('😀').expect("emoji");
    let edits = vec![
        Suggestion::safe("mid-utf8", Span::new(fid, (emoji + 1) as u32, (emoji + 2) as u32), "X"),
        Suggestion::safe("oob", Span::new(fid, 500, 510), "Y"),
        Suggestion::safe("ok-1", Span::new(fid, 4, 5), "t"),
        Suggestion::safe("overlap", Span::new(fid, 4, 6), "zz"),
    ];
    let (out, accepted) = apply_non_overlapping_edits(src, &edits);
    assert_eq!(accepted.len(), 1, "expected only ok-1 accepted, got {accepted:?}");
    assert_eq!(out, "let t = \"😀abc\"\n");

    // Inverted span normalizes to empty insertion at start; must not panic.
    let inv = vec![Suggestion::safe("inv", Span::new(fid, 10, 4), "")];
    let (out2, _) = apply_non_overlapping_edits(src, &inv);
    assert!(std::str::from_utf8(out2.as_bytes()).is_ok());
}

#[test]
fn fix_fallbacks_ignore_nested_comments_raw_strings_and_escaped_quotes() {
    let src = concat!(
        "/* outer /* let x = 1; fn f() { */ @copy struct Decoy {}\n",
        "   still comment */\n",
        "fn decoys() {\n",
        "    let a = r#\"let x = 1; fn f() { @copy \"\"#\"#\n",
        "    let b = \"\\\"let x = 1; @copy\"\n",
        "}\n",
        "@copy\n",
        "struct Real { id: i32 }\n",
        "fn target() {\n",
        "    let x = 1\n",
        "    x = 2\n",
        "    let y = Clock.now()\n",
        "}\n",
    );
    let mut sm = SourceMap::new();
    let fid = sm.add_file("guards.slime", src);

    let real_let = src.rfind("let x = 1").expect("real let");
    let assign_x = src.find("x = 2").expect("assign x");
    let clock_call = src.find("Clock.now()").expect("clock call");
    let real_struct = src.find("struct Real").expect("real struct");

    let mut diags = vec![
        Diagnostic::error("cannot assign to immutable binding `x`")
            .with_code("E0405")
            .with_primary(Span::new(fid, assign_x as u32, (assign_x + 1) as u32), "immutable"),
        Diagnostic::error("capability `Clock` is required but not declared on `target`")
            .with_code("E0315")
            .with_primary(Span::new(fid, clock_call as u32, (clock_call + 11) as u32), "missing cap"),
        Diagnostic::error("`@copy` cannot be applied to type containing non-Copy field")
            .with_code("E0401")
            .with_primary(Span::new(fid, real_struct as u32, (real_struct + 11) as u32), "bad copy"),
    ];

    synthesize_suggestions(&mut diags, &sm, &FixContext::default());

    for d in &diags {
        for s in &d.suggestions {
            assert!(
                s.span.start as usize > src.find("struct Real").expect("unwrap").saturating_sub(10),
                "suggestion modified decoy/comment/string before real code: {s:?}"
            );
        }
    }

    let mut_sugg = diags[0].suggestions.first().expect("mutability suggestion");
    assert_eq!(mut_sugg.span.start as usize, real_let + 4);
    assert_eq!(mut_sugg.replacement, "mut ");
}

#[test]
fn edition_05_migration_preserves_comments_raw_strings_and_double_braces() {
    let src = concat!(
        "// {comment_var}\n",
        "/* {block_var} */\n",
        "fn s() -> str {\n",
        "    let r1 = r\"{raw}\"\n",
        "    let r2 = r#\"{raw2}\"#\n",
        "    let e = \"{{already}}\"\n",
        "    \"set {1, 2}\"\n",
        "}\n",
    );
    let fid = slime_diagnostics::FileId(0);
    let edits = synthesize_edition_05_brace_edits(src, fid);
    let (out, _) = apply_non_overlapping_edits(src, &edits);
    assert_eq!(
        out,
        concat!(
            "// {comment_var}\n",
            "/* {block_var} */\n",
            "fn s() -> str {\n",
            "    let r1 = r\"{raw}\"\n",
            "    let r2 = r#\"{raw2}\"#\n",
            "    let e = \"{{already}}\"\n",
            "    \"set {{1, 2}}\"\n",
            "}\n",
        )
    );
}

#[test]
fn fix_e0301_trailing_comment_and_unfixable_lhs_binop_must_not_corrupt_code() {
    // 1. Span containing a trailing line comment must never wrap the comment inside `(...).to_i32()`.
    let src_comment = "fn f(a: i32, b: i64) -> i32 {\n    a + b // keep\n}\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("comment_binop.slime", src_comment);
    let start = src_comment.find("a + b").expect("expr start");
    let end = src_comment.find("// keep").expect("comment start") + "// keep".len();
    let mut diags = vec![Diagnostic::error("expected `i32`, found `i64`")
        .with_code("E0301")
        .with_primary(Span::new(fid, start as u32, end as u32), "type mismatch")];
    synthesize_suggestions(&mut diags, &sm, &FixContext::default());
    for s in &diags[0].suggestions {
        let (patched, _) = apply_non_overlapping_edits(src_comment, std::slice::from_ref(s));
        assert!(
            !patched.contains("// keep)"),
            "suggestion commented out closing paren: {patched}"
        );
    }

    // 2. Numeric binary op with mismatched types: narrowing rhs should NOT be marked MachineApplicable
    // if it can lose precision or fail to fix the left operand (test `fn f(a: i64, b: i32) -> i32 { a + b }`).
    let src_lhs = "fn f(a: i64, b: i32) -> i32 {\n    a + b\n}\n";
    let mut sm2 = SourceMap::new();
    let fid2 = sm2.add_file("lhs_binop.slime", src_lhs);
    let s2 = src_lhs.find("a + b").expect("expr");
    let mut d2 = vec![Diagnostic::error("expected `i32`, found `i64`")
        .with_code("E0301")
        .with_primary(Span::new(fid2, s2 as u32, (s2 + 5) as u32), "type mismatch")];
    synthesize_suggestions(&mut d2, &sm2, &FixContext::default());
    for s in &d2[0].suggestions {
        if s.applicability == Applicability::MachineApplicable {
            assert_ne!(
                s.replacement, "a + b.to_i32()",
                "unsafe safe-marked fix only converts rhs blindly without knowing operand types: {s:?}"
            );
        }
    }
}

#[test]
fn cause_grouping_separates_distinct_missing_cap_functions_and_groups_same_symbol() {
    let src = concat!(
        "fn alpha() {\n",
        "    let _ = Clock.now()\n",
        "}\n",
        "fn beta() {\n",
        "    let _ = Clock.now()\n",
        "}\n",
        "fn uses_missing() {\n",
        "    let _a = missing_sym\n",
        "    let _b = missing_sym\n",
        "}\n",
    );
    let mut sm = SourceMap::new();
    let fid = sm.add_file("causes.slime", src);
    let c1 = src.find("Clock.now()").expect("first Clock.now");
    let c2 = src.rfind("Clock.now()").expect("second Clock.now");
    let m1 = src.find("missing_sym").expect("first missing");
    let m2 = src.rfind("missing_sym").expect("second missing");

    let diags = vec![
        Diagnostic::error("capability `Clock` is required but not declared on `alpha`")
            .with_code("E0315")
            .with_primary(Span::new(fid, c1 as u32, (c1 + 11) as u32), "needs Clock"),
        Diagnostic::error("capability `Clock` is required but not declared on `beta`")
            .with_code("E0315")
            .with_primary(Span::new(fid, c2 as u32, (c2 + 11) as u32), "needs Clock"),
        Diagnostic::error("cannot find value `missing_sym` in this scope")
            .with_code("E0211")
            .with_primary(Span::new(fid, m1 as u32, (m1 + 11) as u32), "not found"),
        Diagnostic::error("cannot find value `missing_sym` in this scope")
            .with_code("E0211")
            .with_primary(Span::new(fid, m2 as u32, (m2 + 11) as u32), "not found"),
    ];

    let groups = group_diagnostics_by_cause(&diags, &sm);
    let missing_groups: Vec<_> = groups
        .iter()
        .filter(|g| g.code == Some(ErrorCode("E0211")))
        .collect();
    assert_eq!(missing_groups.len(), 1, "same undefined symbol must share one group");
    assert_eq!(missing_groups[0].indices, vec![2, 3]);

    // Fixing `uses { Clock }` on `alpha` does NOT fix `beta`, so they are two distinct root causes.
    let cap_groups: Vec<_> = groups
        .iter()
        .filter(|g| g.code == Some(ErrorCode("E0315")))
        .collect();
    assert_eq!(
        cap_groups.len(),
        2,
        "missing Clock on two different functions (`alpha` and `beta`) must not collapse into one group: {groups:?}"
    );
}

#[test]
fn grouped_json_escapes_special_chars_and_avoids_raw_code_in_cause_key() {
    let mut sm = SourceMap::new();
    let fid = sm.add_file("dir/a\"b\\c.slime", "let s = \"😀\"\n");
    let diags = vec![Diagnostic::error("bad \"msg\"\n\t\\end")
        .with_code("E0211")
        .with_primary(Span::new(fid, 4, 5), "here")];
    let json = render_diagnostics_grouped_json(&diags, &sm, Some("abc123"), Some("slime fix --plan"));
    assert!(json.contains("\"schema_version\":2"), "{json}");
    assert!(json.contains("\"snapshot_digest\":\"abc123\""), "{json}");
    assert!(json.contains("\"cause_group_count\":1"), "{json}");
    assert!(json.contains("\"diagnostic_indices\":[0]"), "{json}");
    assert!(json.contains("bad \\\"msg\\\"\\n\\t\\\\end"), "{json}");
    assert!(
        !json.contains("\"cause_key\":\"dir/a\\\"b\\\\c.slime:E0211"),
        "cause_key must use canonical rule instead of raw E0xxx: {json}"
    );
}
