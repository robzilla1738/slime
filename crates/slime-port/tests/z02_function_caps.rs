//! Function step budgets apply during execution, not just on return.
use slime_port::{port_source, SourceLang};

#[test]
fn nested_call_keeps_runtime_limit() {
    let src = r#"
fn count(n: u64) -> u64 {
    let sum = 0u64
    for i in 0u64..n { sum += i }
    sum
}
@budget(max_steps: 1_024, max_buffer_copies: 0)
pub fn capped(n: u64) -> u64 { count(n) }
"#;
    let port = port_source(SourceLang::Blood, src, "count.blood", false).expect("translate budget");
    assert!(port.slime_source.contains("@budget(steps <= 1024)"));
    assert!(port.slime_source.contains("buffer_copies()"));
    assert!(port.obligations.is_empty());
}

#[test]
fn worker_calls_still_require_review() {
    let src = r#"
fn invoke() { spawn work() }
fn work() {}
@budget(max_steps: 99)
pub fn capped() { invoke() }
"#;
    let port = port_source(SourceLang::Blood, src, "worker.blood", false).expect("translate budget");
    assert!(port.obligations.iter().any(|o| o.kind == "compiled_step_budget"));
}
