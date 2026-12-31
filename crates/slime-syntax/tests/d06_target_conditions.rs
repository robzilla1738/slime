//! Tests for D06 typed target, capability, and feature conditions.

use std::collections::BTreeSet;

use slime_diagnostics::FileId;
use slime_syntax::ast::{ExprKind, ItemKind};
use slime_syntax::targets::{
    covers_all, disjoint, disjoint_with_enables, first_counterexample,
    first_counterexample_with_enables, first_overlap, implies, is_satisfiable_with_enables,
    is_semantically_monotone_with_enables, lookup_target_profile, parse_cond_expr, parse_when_attr,
    TargetCap, TargetCond, TargetContext, ALL_TARGETS,
};
use slime_syntax::{format_source, parse};

fn parse_attr_cond(src: &str) -> Result<TargetCond, String> {
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse error for `{src}`: {:?}",
        parsed.diagnostics.as_slice()
    );
    let attr = &parsed.module.items[0].attrs[0];
    parse_when_attr(attr).map_err(|d| format!("{}: {}", d.code.as_ref().map(|c| c.0).unwrap_or("?"), d.message))
}

#[test]
fn parses_all_typed_predicates_and_combinators() {
    let cases = [
        "@when(target.id == \"linux-x86_64-gnu\") fn f() {}",
        "@when(target.arch == \"wasm32\") fn f() {}",
        "@when(target.os == \"none\") fn f() {}",
        "@when(target.env == \"eabihf\") fn f() {}",
        "@when(target.family == \"bare_metal\") fn f() {}",
        "@when(target.pointer_width == 32) fn f() {}",
        "@when(target.tier != \"planned\") fn f() {}",
        "@when(target.kind == \"web\") fn f() {}",
        "@when(capability.threads && !capability.desktop) fn f() {}",
        "@when(all(target.os == \"linux\", any(feature(\"tls\"), feature(\"quic\")), not(capability.http_ffi))) fn f() {}",
        "@when(true || false) fn f() {}",
    ];
    for src in cases {
        let cond = parse_attr_cond(src).expect("valid typed condition");
        let _ = cond.format_cond();
    }
    for cap in TargetCap::ALL {
        let src = format!("@when(capability.{}) fn f() {{}}", cap.as_str());
        assert_eq!(parse_attr_cond(&src), Ok(TargetCond::Cap(*cap)));
    }
}

#[test]
fn rejects_invalid_typed_conditions_with_e0218() {
    let bad = [
        "@when fn f() {}",
        "@when() fn f() {}",
        "@when(feature(\"a\"), feature(\"b\")) fn f() {}",
        "@when(target.os == \"linx\") fn f() {}",
        "@when(target.arch == \"sparc\") fn f() {}",
        "@when(target.env == \"coff\") fn f() {}",
        "@when(target.family == \"plan9\") fn f() {}",
        "@when(target.tier == \"tier9\") fn f() {}",
        "@when(target.kind == \"mobile\") fn f() {}",
        "@when(target.id == \"mars-cpu-os\") fn f() {}",
        "@when(target.pointer_width == \"32\") fn f() {}",
        "@when(target.pointer_width == 16) fn f() {}",
        "@when(target.unknown == \"x\") fn f() {}",
        "@when(target.os == 42) fn f() {}",
        "@when(foo.os == \"linux\") fn f() {}",
        "@when(capability.warp_drive) fn f() {}",
        "@when(feature(\"1bad\")) fn f() {}",
        "@when(feature(\"\")) fn f() {}",
        "@when(feature(tls)) fn f() {}",
        "@when(all()) fn f() {}",
        "@when(any()) fn f() {}",
        "@when(not()) fn f() {}",
        "@when(bogus(\"x\")) fn f() {}",
    ];
    for src in bad {
        let err = parse_attr_cond(src).expect_err(&format!("expected E0218 for `{src}`"));
        assert!(err.starts_with("E0218:"), "expected E0218 for `{src}`, got `{err}`");
    }
    let eq_assign = parse(FileId(0), "@when(target.os = \"linux\") fn f() {}");
    assert!(eq_assign.diagnostics.has_errors(), "single `=` must be rejected");
}

#[test]
fn contextual_when_expr_formats_and_preserves_when_identifier() {
    let src = "fn pick() -> i32 {\n    when target.os == \"linux\" {\n        1\n    } else when capability.simd {\n        2\n    } else {\n        3\n    }\n}\n";
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics.as_slice());
    let ItemKind::Fn(f) = &parsed.module.items[0].kind else {
        panic!("expected fn");
    };
    let tail = f
        .body
        .as_ref()
        .expect("fn body")
        .tail
        .as_ref()
        .expect("tail expr");
    assert!(matches!(tail.kind, ExprKind::When { .. }));
    if let ExprKind::When { cond, .. } = &tail.kind {
        assert!(parse_cond_expr(cond).is_ok());
    }
    let formatted = format_source(src).expect("format ok");
    let reparsed = parse(FileId(0), &formatted);
    assert!(!reparsed.diagnostics.has_errors(), "{formatted}");
    assert_eq!(format_source(&formatted).expect("idempotent"), formatted);

    // `when` remains a valid variable and function name outside `when <cond> { ... }`,
    // including inside `if`, `match`, and `while` headers.
    let ident_src = "fn when(x: i32) -> i32 { x }\nfn check_headers(flag: i32) -> i32 {\n    let a = if when(flag) { 1 } else { 2 };\n    let b = match when(flag) { 0 => 1, _ => 2 };\n    while when(flag) { break; }\n    let when = a + b;\n    when(when)\n}\n";
    let parsed_id = parse(FileId(0), ident_src);
    assert!(!parsed_id.diagnostics.has_errors(), "{:?}", parsed_id.diagnostics.as_slice());
}

#[test]
fn finite_solver_proves_disjointness_implication_coverage_and_conflicts() {
    let linux = parse_attr_cond("@when(target.os == \"linux\") fn f() {}").expect("linux cond");
    let macos = parse_attr_cond("@when(target.os == \"macos\") fn f() {}").expect("macos cond");
    let browser =
        parse_attr_cond("@when(target.os == \"browser\") fn f() {}").expect("browser cond");
    let wasm_fam =
        parse_attr_cond("@when(target.family == \"wasm\") fn f() {}").expect("wasm family cond");
    let bare = parse_attr_cond("@when(target.os == \"none\") fn f() {}").expect("bare cond");
    let fs_cap = parse_attr_cond("@when(capability.fs) fn f() {}").expect("fs cap cond");
    let threads =
        parse_attr_cond("@when(capability.threads) fn f() {}").expect("threads cap cond");
    let feat_a = parse_attr_cond("@when(feature(\"a\")) fn f() {}").expect("feature a cond");
    let feat_b = parse_attr_cond("@when(feature(\"b\")) fn f() {}").expect("feature b cond");

    assert_eq!(ALL_TARGETS.len(), 29);
    assert!(disjoint(&linux, &macos, &[]));
    assert!(disjoint(&bare, &fs_cap, &[]));
    assert!(implies(&browser, &wasm_fam, &[]));
    assert!(implies(&linux, &threads, &[]));
    assert!(!implies(&wasm_fam, &browser, &[]));
    assert!(first_counterexample(&wasm_fam, &browser, &[])
        .expect("counterexample")
        .contains("wasm32-wasip"));

    assert!(!disjoint(&feat_a, &feat_b, &[]));
    assert!(first_overlap(&feat_a, &feat_b, &[])
        .expect("overlap")
        .contains("features: a, b"));
    let conflicts = vec![("a".to_owned(), "b".to_owned())];
    assert!(disjoint(&feat_a, &feat_b, &conflicts));

    assert!(covers_all(&[linux.clone(), linux.clone().negate()], &[]).is_ok());
    assert!(covers_all(&[linux, macos], &[])
        .expect_err("missing targets")
        .contains("windows-x86_64-msvc"));

    // Evaluation sanity against P08 profiles.
    let wasm = lookup_target_profile("wasm32-unknown-unknown").expect("wasm32 profile");
    let riscv = lookup_target_profile("riscv32-none-elf").expect("riscv32 profile");
    assert!(browser.eval(&TargetContext::from_profile(wasm, BTreeSet::new())));
    assert!(bare.eval(&TargetContext::from_profile(riscv, BTreeSet::new())));
    assert!(!fs_cap.eval(&TargetContext::from_profile(riscv, BTreeSet::new())));
}

#[test]
fn solver_respects_transitive_enables_and_per_profile_folding() {
    let a = TargetCond::Feature("a".to_owned());
    let c = TargetCond::Feature("c".to_owned());
    let enables = vec![
        ("a".to_owned(), "b".to_owned()),
        ("b".to_owned(), "c".to_owned()),
        ("a".to_owned(), "c".to_owned()),
    ];
    // Without enables, `a` does not imply `c` and `a && !c` is satisfiable.
    assert!(first_counterexample(&a, &c, &[]).is_some());
    assert!(!disjoint(&a, &c.clone().negate(), &[]));
    // With transitively closed enables, `a` implies `c`, `a && !c` is unsat/disjoint.
    assert_eq!(first_counterexample_with_enables(&a, &c, &[], &enables), None);
    assert!(disjoint_with_enables(&a, &c.clone().negate(), &[], &enables));
    assert!(!is_satisfiable_with_enables(
        &TargetCond::conjoin(a.clone(), c.clone().negate()),
        &[],
        &enables,
    ));
    // `a || (!a && b && c)`? Better: `(!a && !b && !c)` isn't monotone, while `(c || !a)` IS
    // monotone under `a -> c` (`!a` can only flip true->false by enabling `a`, which forces `c`!).
    let c_or_not_a = TargetCond::disjoin(c, a.negate());
    assert!(is_semantically_monotone_with_enables(&c_or_not_a, &[], &enables));
    assert!(!is_semantically_monotone_with_enables(&c_or_not_a, &[], &[]));

    // 14 features partitioned cleanly across Linux (7) and macOS (7) fold to <= 12 per profile!
    let linux = parse_attr_cond("@when(target.os == \"linux\") fn f() {}").expect("linux");
    let macos = parse_attr_cond("@when(target.os == \"macos\") fn f() {}").expect("macos");
    let mut lf = TargetCond::Bool(true);
    let mut mf = TargetCond::Bool(true);
    for i in 0..7 {
        lf = TargetCond::conjoin(lf, TargetCond::Feature(format!("lx_{i}")));
        mf = TargetCond::conjoin(mf, TargetCond::Feature(format!("mc_{i}")));
    }
    let partitioned = TargetCond::disjoin(
        TargetCond::conjoin(linux, lf),
        TargetCond::conjoin(macos, mf),
    );
    assert!(disjoint_with_enables(&partitioned, &partitioned.clone().negate(), &[], &[]));
}

#[test]
fn dpll_solver_handles_24_and_64_features_with_transitive_enables_and_conflicts() {
    // 24-feature chain f0 -> f1 -> ... -> f23 plus unclosed conflict (f11, f20)
    // and direct assertion over >12 features.
    let enables_24: Vec<(String, String)> = (0..23)
        .map(|i| (format!("f{i}"), format!("f{}", i + 1)))
        .collect();
    let conflicts_24 = vec![("f11".to_owned(), "f23".to_owned())];

    let f0 = TargetCond::Feature("f0".to_owned());
    let f15 = TargetCond::Feature("f15".to_owned());
    let f23 = TargetCond::Feature("f23".to_owned());

    // Without enables/conflicts, f0 && !f23 is satisfiable.
    assert!(is_satisfiable_with_enables(
        &TargetCond::conjoin(f0.clone(), f23.clone().negate()),
        &[],
        &[],
    ));
    // With transitive enables f0 -> ... -> f23, f0 implies f23 (and even f0 alone hits f11/f23 conflict).
    assert_eq!(
        first_counterexample_with_enables(&f0, &f23, &[], &enables_24),
        None
    );
    assert!(disjoint_with_enables(&f0, &f15.clone().negate(), &[], &enables_24));
    assert!(!is_satisfiable_with_enables(&f0, &conflicts_24, &enables_24));
    assert!(disjoint_with_enables(&f0, &f23, &conflicts_24, &enables_24));

    // Monotonicity over 24 features: (f23 || !f0) is monotone under f0 -> ... -> f23.
    let f23_or_not_f0 = TargetCond::disjoin(f23.clone(), f0.clone().negate());
    assert!(is_semantically_monotone_with_enables(&f23_or_not_f0, &[], &enables_24));
    assert!(!is_semantically_monotone_with_enables(&f23_or_not_f0, &[], &[]));

    // 64 distinct features (far beyond legacy MAX_SOLVER_FEATURES=12): solved exactly in ms.
    let mut conj_64 = TargetCond::Bool(true);
    for i in 0..64 {
        conj_64 = TargetCond::conjoin(conj_64, TargetCond::Feature(format!("g{i}")));
    }
    let g0 = TargetCond::Feature("g0".to_owned());
    let g63 = TargetCond::Feature("g63".to_owned());
    assert!(disjoint_with_enables(&conj_64, &g63.clone().negate(), &[], &[]));
    assert_eq!(first_counterexample_with_enables(&conj_64, &g0, &[], &[]), None);
    assert!(is_satisfiable_with_enables(&conj_64, &[], &[]));
}
