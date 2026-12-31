//! Blind adversarial tests for Wave 1D M02 nested `grad(...)` DAG differentiation
//! (PR #559, reviewer helium-birch).
#![allow(clippy::unwrap_used)]

use slime_lower::{compile_to_mir_with_profile, BuildProfile};
use slime_vm::{Value, Vm};

fn eval_f64(src: &str, entry: &str, args: Vec<Value>) -> f64 {
    let module =
        compile_to_mir_with_profile("m02_birch_nested.slime", src, BuildProfile::Dev).unwrap_or_else(|diags| {
            let msgs: Vec<_> = diags.iter().map(|d| format!("{:?}: {}", d.code, d.message)).collect();
            panic!("expected compile success, got:\n{}", msgs.join("\n"));
        });
    let mut vm = Vm::new(&module);
    match vm.call_by_name(entry, args).expect("vm call failed") {
        Value::F64(v) => v,
        other => panic!("expected F64, got {other:?}"),
    }
}

fn compile_err_codes(src: &str) -> String {
    match compile_to_mir_with_profile("m02_birch_err.slime", src, BuildProfile::Dev) {
        Ok(_) => panic!("expected compilation error for recursive nested grad cycle"),
        Err(diags) => diags
            .iter()
            .map(|d| format!("{:?}: {}", d.code, d.message))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[test]
fn three_level_nested_grad_matches_finite_difference() {
    let src = r#"
fn inner(x: f64) -> f64 {
    x * x * x
}

fn mid(x: f64) -> f64 {
    let (_v1, d1) = grad(inner)(x);
    d1 * x + 2.0f64 * x
}

fn outer(x: f64) -> f64 {
    let (_v2, d2) = grad(mid)(x);
    d2 * x
}

pub fn eval_outer(x: f64) -> f64 {
    outer(x)
}

pub fn d_outer(x: f64) -> f64 {
    let (_v, g) = grad(outer)(x);
    g
}
"#;
    let x = 1.5;
    let h = 1e-6;
    let fd = (eval_f64(src, "eval_outer", vec![Value::F64(x + h)])
        - eval_f64(src, "eval_outer", vec![Value::F64(x - h)]))
        / (2.0 * h);
    let got = eval_f64(src, "d_outer", vec![Value::F64(x)]);
    let exact = 27.0 * x * x + 2.0;
    assert!((got - exact).abs() < 1e-9, "got={got}, exact={exact}");
    assert!((got - fd).abs() < 1e-5, "got={got}, fd={fd}");
}

#[test]
fn diamond_nested_grad_dag_matches_exact_derivative() {
    let src = r#"
fn leaf(x: f64) -> f64 {
    x * x + 3.0f64 * x
}

fn left_branch(x: f64) -> f64 {
    let (_v, g) = grad(leaf)(x);
    g * x
}

fn right_branch(x: f64) -> f64 {
    let (_v, g) = grad(leaf)(x);
    g * 2.0f64 + x * x
}

fn diamond(x: f64) -> f64 {
    left_branch(x) + right_branch(x)
}

pub fn d_diamond(x: f64) -> f64 {
    let (_v, g) = grad(diamond)(x);
    g
}
"#;
    let x = 2.25;
    let got = eval_f64(src, "d_diamond", vec![Value::F64(x)]);
    let exact = 6.0 * x + 7.0;
    assert!((got - exact).abs() < 1e-9, "got={got}, exact={exact}");
}

#[test]
fn self_recursive_and_mutually_recursive_grad_cycles_rejected() {
    let self_rec = r#"
fn self_cycle(x: f64) -> f64 {
    if x > 1000.0f64 {
        0.0f64
    } else {
        let (_v, g) = grad(self_cycle)(x);
        g
    }
}

pub fn run(x: f64) -> f64 {
    let (_v, g) = grad(self_cycle)(x);
    g
}
"#;
    let err1 = compile_err_codes(self_rec);
    assert!(
        err1.contains("E_AD_UNSUPPORTED_OP"),
        "expected E_AD_UNSUPPORTED_OP for self-cycle, got:\n{err1}"
    );

    let mutual = r#"
fn cyc_a(x: f64) -> f64 {
    if x > 1000.0f64 { 0.0f64 } else { let (_v, g) = grad(cyc_b)(x); g }
}

fn cyc_b(x: f64) -> f64 {
    if x > 1000.0f64 { 0.0f64 } else { let (_v, g) = grad(cyc_a)(x); g }
}

pub fn run(x: f64) -> f64 {
    let (_v, g) = grad(cyc_a)(x);
    g
}
"#;
    let err2 = compile_err_codes(mutual);
    assert!(
        err2.contains("E_AD_UNSUPPORTED_OP"),
        "expected E_AD_UNSUPPORTED_OP for mutual cycle, got:\n{err2}"
    );
}
