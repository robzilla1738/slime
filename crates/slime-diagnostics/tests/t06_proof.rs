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
        rewritten.starts_with("// fn fake() {\n"),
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
