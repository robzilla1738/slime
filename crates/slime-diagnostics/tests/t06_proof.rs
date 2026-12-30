//! Baseline failing proofs and passing controls for T06 diagnostic/fix defects.

use slime_diagnostics::{
    apply_non_overlapping_edits, synthesize_suggestions, Diagnostic, FixContext, SourceMap, Span,
};

#[test]
fn passing_control_safe_colons_and_call_site_mut_fixes_leave_comments_alone() {
    let src = "// Option::None in comment\nfn bump(mut x: i32) { x += 1 }\nfn f() -> i32 {\n    let mut n = 0\n    bump(n)\n    n\n}\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("control.slime", src);
    let n_pos = src.find("bump(n)").expect("call present") + 5;
    let mut diags = vec![Diagnostic::error("mutable parameter requires `mut` at call site")
        .with_code("E0406")
        .with_primary(Span::new(fid, n_pos as u32, (n_pos + 1) as u32), "pass `mut`")];
    synthesize_suggestions(&mut diags, &sm, &FixContext::default());
    let safe: Vec<_> = diags[0]
        .suggestions
        .iter()
        .filter(|s| s.is_safe())
        .cloned()
        .collect();
    assert_eq!(safe.len(), 1);
    let (rewritten, applied) = apply_non_overlapping_edits(src, &safe);
    assert_eq!(applied.len(), 1);
    assert!(rewritten.starts_with("// Option::None in comment\n"));
    assert!(rewritten.contains("bump(mut n)"));
}

#[test]
fn mutability_fallback_must_not_rewrite_let_inside_comment_or_string() {
    let src = "// let count = 0\nfn f(count: i32) -> i32 {\n    let s = \"let count\"\n    count = 2\n    count\n}\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("comment_let.slime", src);
    let assign_pos = src.find("count = 2").expect("assign present");
    let mut diags = vec![Diagnostic::error("cannot assign to immutable binding `count`")
        .with_code("E0405")
        .with_primary(Span::new(fid, assign_pos as u32, (assign_pos + 5) as u32), "immutable")];
    synthesize_suggestions(&mut diags, &sm, &FixContext::default());
    let safe: Vec<_> = diags[0]
        .suggestions
        .iter()
        .filter(|s| s.is_safe())
        .cloned()
        .collect();
    let (rewritten, _) = apply_non_overlapping_edits(src, &safe);
    assert!(
        rewritten.starts_with("// let count = 0\n"),
        "fix modified comment:\n{rewritten}"
    );
    assert!(
        rewritten.contains("let s = \"let count\""),
        "fix modified string literal:\n{rewritten}"
    );
}

#[test]
fn missing_cap_fallback_must_not_rewrite_fn_inside_comment() {
    let src = "fn real() {\n    // fn fake() {\n    Clock.now()\n}\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("comment_fn.slime", src);
    let call_pos = src.find("Clock.now()").expect("call present");
    let mut diags = vec![Diagnostic::error("missing capability `Clock`")
        .with_code("E0315")
        .with_primary(Span::new(fid, call_pos as u32, (call_pos + 11) as u32), "needs Clock")];
    synthesize_suggestions(&mut diags, &sm, &FixContext::default());
    let safe: Vec<_> = diags[0]
        .suggestions
        .iter()
        .filter(|s| s.is_safe())
        .cloned()
        .collect();
    let (rewritten, _) = apply_non_overlapping_edits(src, &safe);
    assert!(
        rewritten.contains("    // fn fake() {\n"),
        "fix rewrote comment header:\n{rewritten}"
    );
    assert!(
        rewritten.contains("fn real() uses { Clock } {"),
        "expected uses clause on real fn:\n{rewritten}"
    );
}

#[test]
fn remove_copy_fallback_must_not_delete_copy_mention_in_comment() {
    let src = "// never write @copy here\nstruct Ok { s: String }\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("comment_copy.slime", src);
    let st_pos = src.find("struct Ok").expect("struct present");
    let mut diags = vec![Diagnostic::error("struct `Ok` cannot be `@copy`")
        .with_code("E0401")
        .with_primary(Span::new(fid, st_pos as u32, (st_pos + 9) as u32), "non-copy field")];
    synthesize_suggestions(&mut diags, &sm, &FixContext::default());
    let safe: Vec<_> = diags[0]
        .suggestions
        .iter()
        .filter(|s| s.is_safe())
        .cloned()
        .collect();
    let (rewritten, _) = apply_non_overlapping_edits(src, &safe);
    assert_eq!(rewritten, src, "fix deleted @copy inside comment:\n{rewritten}");
}

#[test]
fn fix_synthesis_clamps_unicode_and_eof_spans_without_panicking() {
    // 'é' is 2 bytes at offset 3..5; offset 4 is mid-character.
    let src = "fn é() { x }\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("utf8.slime", src);
    let mid = Span::new(fid, 4, 5);
    let eof = Span::new(fid, (src.len() + 20) as u32, (src.len() + 30) as u32);
    let mut diags = vec![
        Diagnostic::error("mutable parameter requires `mut`")
            .with_code("E0406")
            .with_primary(mid, "mid"),
        Diagnostic::error("missing capability `Clock`")
            .with_code("E0315")
            .with_primary(eof, "eof"),
        Diagnostic::error("not callable")
            .with_code("E0308")
            .with_primary(eof, "eof"),
        Diagnostic::error("cannot assign to immutable binding `x`")
            .with_code("E0405")
            .with_primary(mid, "mid"),
    ];
    synthesize_suggestions(&mut diags, &sm, &FixContext::default());
}

#[test]
fn numeric_binop_mismatch_converts_operand_not_whole_sum() {
    let cases = [
        ("fn f(a: i32, b: i64) -> i32 { a + b }\n", "a + b", "a + b.to_i32()"),
        (
            "fn f(a: i32, b: i64, c: i32) -> i32 { a + (b * c) }\n",
            "a + (b * c)",
            "a + (b * c).to_i32()",
        ),
    ];
    for (src, expr, expected_first) in cases {
        let mut sm = SourceMap::new();
        let fid = sm.add_file("num.slime", src);
        let start = src.find(expr).expect("expr");
        let mut diags = vec![Diagnostic::error("type mismatch: expected `i32`, found `i64`")
            .with_code("E0301")
            .with_primary(Span::new(fid, start as u32, (start + expr.len()) as u32), "expected `i32`")];
        synthesize_suggestions(&mut diags, &sm, &FixContext::default());
        assert_eq!(
            diags[0].suggestions.first().map(|s| s.replacement.as_str()),
            Some(expected_first),
            "unexpected suggestion for {expr}: {:?}",
            diags[0].suggestions
        );
    }

    // Multiple top-level operators must not guess wrong precedence.
    let src = "fn f(a: i32, b: i64, c: i32) -> i32 { a + b * c }\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("prec.slime", src);
    let expr = "a + b * c";
    let start = src.find(expr).expect("expr");
    let mut diags = vec![Diagnostic::error("type mismatch: expected `i32`, found `i64`")
        .with_code("E0301")
        .with_primary(Span::new(fid, start as u32, (start + expr.len()) as u32), "expected `i32`")];
    synthesize_suggestions(&mut diags, &sm, &FixContext::default());
    assert!(
        diags[0].suggestions.iter().all(|s| !s.replacement.contains("b * c.to_i32()")),
        "must not split compound precedence: {:?}",
        diags[0].suggestions
    );
}

#[test]
fn diagnostics_group_by_cause_and_emit_rule_and_schema_v2() {
    let src = "fn f() { let x = 1\n x }\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("grp.slime", src);
    let sp = Span::new(fid, 13, 14);
    let diags = vec![
        Diagnostic::error("type mismatch: expected `i32`, found `i64`")
            .with_code("E0301")
            .with_primary(sp, "first"),
        Diagnostic::error("type mismatch: expected `i32`, found `i64`")
            .with_code("E0301")
            .with_primary(sp, "duplicate cause"),
    ];
    assert_eq!(diags[0].rule(), "types/mismatch");
    let groups = slime_diagnostics::group_diagnostics_by_cause(&diags, &sm);
    assert_eq!(groups.len(), 1, "expected identical causes grouped");
    assert_eq!(groups[0].indices.len(), 2);
    let json = slime_diagnostics::render_diagnostics_grouped_json(
        &diags,
        &sm,
        Some("deadbeef"),
        Some("slime fix --plan"),
    );
    assert!(json.contains("\"schema_version\":2"), "{json}");
    assert!(json.contains("\"rule\":\"types/mismatch\""), "{json}");
    assert!(json.contains("\"snapshot_digest\":\"deadbeef\""), "{json}");
    assert!(json.contains("\"next_step\":\"slime fix --plan\""), "{json}");
    assert!(json.contains("\"cause_group_count\":1"), "{json}");
    assert!(json.contains("\"diagnostic_indices\":[0,1]"), "{json}");
}

#[test]
fn utf16_pos_and_offset_roundtrip_surrogate_pairs_and_clamp_oob() {
    let src = "// 🚀 漢字\r\nfn ok() -> i32 { 0 }\n";
    let sf = slime_diagnostics::SourceFile::new(slime_diagnostics::FileId(0), "u.slime", src);
    let fn_off = src.find("fn ok").expect("fn");
    assert_eq!(sf.utf16_pos(fn_off as u32), (1, 0));
    assert_eq!(sf.offset_from_utf16(1, 0), Some(fn_off));
    let cjk_off = src.find('漢').expect("cjk");
    // "// " (3) + rocket surrogate pair (2) + " " (1) = UTF-16 col 6.
    assert_eq!(sf.utf16_pos(cjk_off as u32), (0, 6));
    assert_eq!(sf.offset_from_utf16(0, 6), Some(cjk_off));
    // Mid-UTF-8 byte offset inside rocket clamps safely instead of panicking.
    let rocket_off = src.find('🚀').expect("rocket");
    assert_eq!(sf.utf16_pos((rocket_off + 2) as u32), (0, 3));
    assert_eq!(sf.utf16_pos((src.len() + 99) as u32), sf.utf16_pos(src.len() as u32));
}

#[test]
fn round2_binop_cast_not_safe_comment_skipped_and_cap_causes_split() {
    // Unverified binary-op numeric casts must never claim `safe: true` before compile-checking.
    let src = "fn f(a: i64, b: i32) -> i32 { a + b }\n";
    let mut sm = SourceMap::new();
    let fid = sm.add_file("binop.slime", src);
    let st = src.find("a + b").expect("expr");
    let mut diags = vec![Diagnostic::error("type mismatch: expected `i32`, found `i64`")
        .with_code("E0301")
        .with_primary(Span::new(fid, st as u32, (st + 5) as u32), "expected `i32`")];
    synthesize_suggestions(&mut diags, &sm, &FixContext::default());
    assert!(
        diags[0].suggestions.iter().all(|s| !s.is_safe()),
        "blind binary-op cast must not claim safe: {:?}",
        diags[0].suggestions
    );

    // Trailing comment inside span must not emit `(b // keep).to_i32()`.
    let csrc = "fn f(a: i32, b: i64) -> i32 { a + b // keep\n}\n";
    let cfid = sm.add_file("comment.slime", csrc);
    let cst = csrc.find("a + b // keep").expect("expr");
    let mut cdiags = vec![Diagnostic::error("type mismatch: expected `i32`, found `i64`")
        .with_code("E0301")
        .with_primary(Span::new(cfid, cst as u32, (cst + 13) as u32), "expected `i32`")];
    synthesize_suggestions(&mut cdiags, &sm, &FixContext::default());
    assert!(
        cdiags[0].suggestions.is_empty(),
        "must not synthesize cast over trailing comment: {:?}",
        cdiags[0].suggestions
    );

    // Distinct functions missing the same capability must not collapse into one cause group.
    let cap_src = "fn alpha() { Clock.now() }\nfn beta() { Clock.now() }\n";
    let cap_fid = sm.add_file("causes.slime", cap_src);
    let a = cap_src.find("Clock.now()").expect("alpha") as u32;
    let b = cap_src.rfind("Clock.now()").expect("beta") as u32;
    let cap_diags = vec![
        Diagnostic::error("missing capability `Clock` required by this call")
            .with_code("E0315")
            .with_primary(Span::new(cap_fid, a, a + 11), "needs Clock"),
        Diagnostic::error("missing capability `Clock` required by this call")
            .with_code("E0315")
            .with_primary(Span::new(cap_fid, b, b + 11), "needs Clock"),
    ];
    let groups = slime_diagnostics::group_diagnostics_by_cause(&cap_diags, &sm);
    assert_eq!(groups.len(), 2, "distinct functions must stay separate: {groups:?}");
}
