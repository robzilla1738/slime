//! Long left-associative chains must check on an ordinary test worker stack.
use slime_check::{check_module_with_edition, Edition};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check_chain(operand: &str) -> bool {
    let sum = vec![operand; 64].join(" + ");
    let src = format!("pub fn sum(x: i32) -> i32 {{ {sum} }}");
    let parsed = parse(FileId(0), &src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    !check_module_with_edition(&hir, Edition::V05).diagnostics.has_errors()
}

#[test]
fn long_sum_checks_on_default_stack() {
    assert!(check_chain("x"));
}

#[test]
fn long_sum_still_rejects_non_numeric_terms() {
    assert!(!check_chain("true"));
}
