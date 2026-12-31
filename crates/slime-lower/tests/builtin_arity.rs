//! Wrong-arity builtin calls are rejected cleanly by type checking and lowering.

use slime_check::{check_module, CheckResult};
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module, ModuleId};
use slime_lower::lower_to_mir;
use slime_syntax::parse;

fn check_source(source: &str) -> (slime_hir::HirModule, CheckResult) {
    let parsed = parse(FileId(0), source);
    assert!(!parsed.diagnostics.has_errors(), "unexpected parse errors: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let check = check_module(&hir);
    (hir, check)
}

fn has_code(diags: &[Diagnostic], code: &str) -> bool {
    diags.iter().any(|d| d.code.map(|c| c.as_str()) == Some(code))
}

#[test]
fn builtin_constructors_and_simulate_reject_bad_arity_in_check() {
    let cases = [
        "pub fn main() { let _ = Some() }",
        "pub fn main() { let _ = Some(1, 2) }",
        "pub fn main() { let _ = Ok() }",
        "pub fn main() { let _ = Ok(1, 2) }",
        "pub fn main() { let _ = Err() }",
        "pub fn main() { let _ = Err(1, 2) }",
        "pub fn main() { let _ = simulate() }",
        "pub fn main() { let _ = simulate(1) }",
    ];
    for src in cases {
        let (_hir, check) = check_source(src);
        assert!(
            has_code(check.diagnostics.as_slice(), "E0309"),
            "expected E0309 for `{src}`, got {:?}",
            check.diagnostics
        );
    }

    let path = format!("{}/../../conformance/cases/feature/types_collections.slime", env!("CARGO_MANIFEST_DIR"));
    let src = std::fs::read_to_string(&path).expect("read types_collections.slime");
    let mutated = src.replacen("Some(1)", "Some()", 1);
    assert_ne!(mutated, src, "fixture must contain Some(1)");
    let (_hir, check) = check_source(&mutated);
    assert!(
        has_code(check.diagnostics.as_slice(), "E0309"),
        "expected E0309 for mutated types_collections.slime, got {:?}",
        check.diagnostics
    );
}

#[test]
fn lower_to_mir_rejects_wrong_arity_builtins_without_panicking() {
    let calls = [
        "Some()",
        "Some(1, 2)",
        "Ok()",
        "Ok(1, 2)",
        "Err()",
        "Err(1, 2)",
        "swap()",
        "swap(1)",
        "replace()",
        "replace(1)",
        "sin()",
        "refract()",
        "refract(1, 2)",
        "reflect()",
        "reflect(1)",
        "normalize()",
        "normalize(1, 2)",
        "length()",
        "length(1, 2)",
        "distance()",
        "distance(1)",
        "dot()",
        "dot(1)",
        "cross()",
        "cross(1)",
        "simulate()",
        "simulate(1)",
    ];
    for call in calls {
        let src = format!("pub fn main() {{ let _ = {call} }}");
        let (hir, check) = check_source(&src);
        let errs = lower_to_mir("builtin_arity", &hir, &check)
            .expect_err(&format!("expected lowering error for `{call}`"));
        assert!(
            has_code(&errs, "E0323"),
            "expected E0323 when lowering `{call}`, got {errs:?}"
        );
    }
}
