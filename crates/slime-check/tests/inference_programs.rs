//! Source-level checks for late constraints that cross many inference links.
use slime_check::{
    check_module_for_target, CheckResult, Edition, FloatTy, IntTy, PointerWidth, Ty,
};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse_with_edition;
use std::fmt::Write;

fn chain(steps: usize, result: &str, first: &str, zero: &str) -> String {
    // Each unsuffixed zero adds another constraint. Only the final return
    // fixes the type of the first literal and all intermediate identity calls.
    let mut src = format!(
        "fn identity<T>(x: T) -> T {{ x }}\nfn run() -> {result} {{\nlet x0 = identity({first})\n"
    );
    for i in 0..steps {
        writeln!(src, "let x{} = identity(x{i} + {zero})", i + 1).expect("write source");
    }
    writeln!(src, "x{steps}\n}}").expect("write return");
    src
}

fn check(src: &str, width: PointerWidth) -> CheckResult {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    check_module_for_target(&hir, width)
}

#[test]
fn late_return_type_matches_explicit_literal_at_every_generic_call() {
    for (result, first, zero, expected) in [
        ("u64", "4294967296", "0", Ty::Int(IntTy::U64)),
        ("f64", "1.5", "0.0", Ty::Float(FloatTy::F64)),
    ] {
        for steps in [2, 128, 129, 513] {
            let inferred = chain(steps, result, first, zero);
            let explicit = chain(steps, result, &format!("{first}{result}"), zero);
            for width in [PointerWidth::W32, PointerWidth::W64] {
                let reference = check(&explicit, width);
                let actual = check(&inferred, width);
                assert!(
                    !reference.diagnostics.has_errors(),
                    "{:?}",
                    reference.diagnostics
                );
                assert!(!actual.diagnostics.has_errors(), "{:?}", actual.diagnostics);
                assert_eq!(actual.call_type_args.len(), steps + 1);
                for args in actual.call_type_args.values() {
                    assert_eq!(args.as_slice(), std::slice::from_ref(&expected));
                }
                assert_eq!(actual.call_type_args, reference.call_type_args);
                assert_eq!(actual.expr_types, reference.expr_types);
            }
        }
    }
}

#[test]
fn late_range_checks_point_to_the_original_literal_and_use_target_width() {
    for (result, first, width) in [
        ("u8", "256", PointerWidth::W32),
        ("u8", "256", PointerWidth::W64),
        ("usize", "4294967296", PointerWidth::W32),
    ] {
        let src = chain(257, result, first, "0");
        let diagnostics = check(&src, width).diagnostics.into_vec();
        let [error] = diagnostics.as_slice() else {
            panic!("expected one range diagnostic, got {diagnostics:?}");
        };
        assert_eq!(error.code.map(|c| c.as_str()), Some("E0319"));
        assert!(error.message.contains(&format!("`{result}`")), "{error:?}");
        let span = error.primary_span().expect("literal range");
        assert_eq!(&src[span.start as usize..span.end as usize], first);
    }
    let valid = chain(257, "usize", "4294967296", "0");
    let wide = check(&valid, PointerWidth::W64);
    assert!(!wide.diagnostics.has_errors(), "{:?}", wide.diagnostics);
    assert!(wide
        .call_type_args
        .values()
        .all(|args| args == &[Ty::Int(IntTy::Usize)]));
}
