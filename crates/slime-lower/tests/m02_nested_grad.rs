//! Wave 1D regression tests for nested `grad(...)` DAG lowering and cycle rejection (M02).
use slime_lower::{compile_to_mir_with_profile, BuildProfile};

#[test]
fn nested_grad_non_cyclic_lowers_and_cyclic_fails_closed() {
    let dag_src = r#"
fn inner(x: f64) -> f64 { x * x }
fn outer(x: f64) -> f64 { let (_v, g) = grad(inner)(x); g }
pub fn main() -> f64 { let (_v, g) = grad(outer)(3.0f64); g }
"#;
    let res = compile_to_mir_with_profile("nested_grad_dag.slime", dag_src, BuildProfile::Dev);
    // Must no longer fail with blanket "nested `grad(...)` ... is not yet supported";
    // either differentiates cleanly or reports an honest MIR autodiff op diagnostic.
    if let Err(diags) = res {
        assert!(
            !diags.iter().any(|d| d.message.contains("nested `grad(...)` inside")),
            "blanket nested grad rejection should be replaced by DAG topological lowering: {diags:?}"
        );
    }

    let cyc_src = r#"
fn loop_grad(x: f64) -> f64 { let (_v, g) = grad(loop_grad)(x); g }
pub fn main() -> f64 { let (_v, g) = grad(loop_grad)(2.0f64); g }
"#;
    let cyc_err = compile_to_mir_with_profile("nested_grad_cyc.slime", cyc_src, BuildProfile::Dev)
        .expect_err("recursive grad cycle must fail closed");
    assert!(
        cyc_err.iter().any(|d| d.message.contains("cycle")
            && d.code.as_ref().map(|c| c.0) == Some("E_AD_UNSUPPORTED_OP")),
        "expected cycle diagnostic, got: {cyc_err:?}"
    );
}
