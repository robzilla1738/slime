//! An unmetered fixture and a zero-budget function are distinct contracts.
use slime_mir::{Function, Module, Span, Type};

#[test]
fn empty_unbounded_and_zero_are_not_conflated() {
    let mut m = Module::new("fixture_defaults");
    assert!(!m.has_function_budgets());
    let plain = Function::new("plain", Type::Unit, Span::synthetic());
    assert_eq!(plain.step_budget, None);
    let _ = m.add_function(plain);
    assert!(!m.has_function_budgets());
    let mut zero = Function::new("zero", Type::Unit, Span::synthetic());
    zero.step_budget = Some(0);
    let _ = m.add_function(zero);
    assert!(m.has_function_budgets());
    assert_eq!(m.functions[0].step_budget, None);
}
