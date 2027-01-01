//! An explicit provider in a test must satisfy the called function's needs.
#[path = "support/t11_t12_parity.rs"]
#[allow(dead_code)]
mod support;

const SOURCE: &str = r#"
capability Tasks {}
struct Pool {}
fn square(n: usize) -> usize uses { Tasks } { n * n }
test "provided" {
    let pool = Pool {}
    with { Tasks: pool } { assert square(3usize) == 9usize }
}
pub fn main() -> i32 {
    let pool = Pool {}
    with { Tasks: pool } { if square(4usize) == 16usize { 0i32 } else { 1i32 } }
}
"#;

#[test]
fn explicit_test_provider() {
    let mir = support::compile_mir_opts("test_provider_scope", SOURCE, slime_check::PointerWidth::W64, slime_check::Edition::V05, None, false);
    assert!(mir.test_roots.iter().any(|id| mir.functions[id.index()].needs.contains("Tasks")));
    support::run_4_backends_i32("test_provider_main", SOURCE, &[("main", 0)], false);
}
